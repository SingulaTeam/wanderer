// Package xray runs Xray inside the Android app.
//
// gomobile binds it into an AAR. Three instances may run. The tunnel: the VPN
// service establishes the TUN interface and passes its descriptor to Start,
// and the sockets Xray opens to the node go to the service's Protector, so
// they leave beside the TUN instead of into it. The relay (StartRelay): local
// entries to Control Planes' fronts, for networks that block the Control
// Planes themselves; its sockets are not protected, so while the tunnel is up
// they travel through it like the app's own — to a front on the node's own
// address too. The trial (StartTrial): a local entry per way to a node, to
// find the one that gets through before the tunnel goes up; its sockets are
// not protected either, and the service leaves the app out of the VPN then.
package xray

import (
	"context"
	"fmt"
	"net"
	"os"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	xnet "github.com/xtls/xray-core/common/net"
	"github.com/xtls/xray-core/common/platform"
	"github.com/xtls/xray-core/core"
	"github.com/xtls/xray-core/features/stats"
	"github.com/xtls/xray-core/infra/conf/serial"
	_ "github.com/xtls/xray-core/main/distro/all"
	"github.com/xtls/xray-core/transport/internet"
)

// Protector keeps a socket out of the VPN: VpnService.protect.
type Protector interface {
	Protect(fd int) bool
}

var (
	mu       sync.Mutex
	instance *core.Instance
	relay    *core.Instance
	trial    *core.Instance
	// node is the address the tunnel's sockets go to, "ip:port"; only those
	// are protected.
	node string
	// protector is the running VPN service.
	protector Protector
)

// relayMark is the socket mark the relay's and the trial's configurations
// name (see wanderer_core::front). Every instance dials through one dialer, and a front
// may be at the node's own address: the mark is what tells their sockets
// apart. It is never set on a socket.
const relayMark = 0x57

// dialTimeout is Xray's own.
const dialTimeout = 16 * time.Second

// dialer opens every instance's sockets, protecting the tunnel's.
type dialer struct {
	internet.DefaultSystemDialer
}

// Once, before any instance dials: Xray does not guard the change.
func init() {
	internet.UseAlternativeSystemDialer(&dialer{})
}

// SetProtector hands the tunnel's sockets to the node to p, in place of any
// protector before it.
func SetProtector(p Protector) {
	mu.Lock()
	defer mu.Unlock()
	protector = p
}

// Dial opens a socket for one of the instances.
func (d *dialer) Dial(ctx context.Context, src xnet.Address, dest xnet.Destination, sockopt *internet.SocketConfig) (net.Conn, error) {
	if sockopt.GetMark() == relayMark {
		return d.DefaultSystemDialer.Dial(ctx, src, dest, nil)
	}
	mu.Lock()
	target, p := node, protector
	mu.Unlock()
	if dest.Network != xnet.Network_TCP || dest.NetAddr() != target {
		return d.DefaultSystemDialer.Dial(ctx, src, dest, sockopt)
	}
	direct := net.Dialer{Timeout: dialTimeout, Control: func(_, _ string, c syscall.RawConn) error {
		return protect(p, c)
	}}
	return direct.DialContext(ctx, "tcp", target)
}

// protect keeps a socket out of the VPN. One the service refuses is not used:
// it would go into the tunnel it is to carry.
func protect(p Protector, c syscall.RawConn) error {
	if p == nil {
		return fmt.Errorf("no VPN service to protect a socket")
	}
	refused := false
	if err := c.Control(func(fd uintptr) { refused = !p.Protect(int(fd)) }); err != nil {
		return err
	}
	if refused {
		return fmt.Errorf("the VPN service refused to protect a socket")
	}
	return nil
}

// Start runs the tunnel on config, reading packets from the TUN descriptor
// fd, to the node at nodeAddress ("ip:port"), in place of any tunnel already
// running. The descriptor stays the caller's: Xray reads a duplicate and
// closes only that.
func Start(config string, fd int, nodeAddress string) error {
	mu.Lock()
	defer mu.Unlock()
	stopLocked()
	node = nodeAddress

	if err := os.Setenv(platform.TunFdKey, strconv.Itoa(fd)); err != nil {
		return err
	}
	return replace(&instance, config)
}

// Stop stops Xray, if it runs.
func Stop() {
	mu.Lock()
	defer mu.Unlock()
	stopLocked()
}

func stopLocked() { stop(&instance) }

// replace runs config in the place of what runs in slot, if anything.
func replace(slot **core.Instance, config string) error {
	stop(slot)
	parsed, err := serial.LoadJSONConfig(strings.NewReader(config))
	if err != nil {
		return fmt.Errorf("the configuration: %w", err)
	}
	inst, err := core.New(parsed)
	if err != nil {
		return err
	}
	if err := inst.Start(); err != nil {
		_ = inst.Close()
		return err
	}
	*slot = inst
	return nil
}

func stop(slot **core.Instance) {
	if *slot != nil {
		_ = (*slot).Close()
		*slot = nil
	}
}

// StartRelay runs the relay on config, in place of any relay running. It
// needs no VPN: what it reaches is Control Planes' fronts.
func StartRelay(config string) error {
	mu.Lock()
	defer mu.Unlock()
	return replace(&relay, config)
}

// StopRelay stops the relay, if it runs.
func StopRelay() {
	mu.Lock()
	defer mu.Unlock()
	stop(&relay)
}

// StartTrial runs the trial on config, in place of any trial running.
func StartTrial(config string) error {
	mu.Lock()
	defer mu.Unlock()
	return replace(&trial, config)
}

// StopTrial stops the trial, if it runs.
func StopTrial() {
	mu.Lock()
	defer mu.Unlock()
	stop(&trial)
}

// Running reports whether the tunnel runs.
func Running() bool {
	mu.Lock()
	defer mu.Unlock()
	return instance != nil
}

// Uplink is the bytes the device has sent into the tunnel since Start.
func Uplink() int64 { return counter("uplink") }

// Downlink is the bytes the device has received from the tunnel since
// Start.
func Downlink() int64 { return counter("downlink") }

func counter(direction string) int64 {
	mu.Lock()
	defer mu.Unlock()
	if instance == nil {
		return 0
	}
	manager, ok := instance.GetFeature(stats.ManagerType()).(stats.Manager)
	if !ok {
		return 0
	}
	c := manager.GetCounter("inbound>>>tun>>>traffic>>>" + direction)
	if c == nil {
		return 0
	}
	return c.Value()
}

// Version is Xray's version.
func Version() string {
	return core.Version()
}
