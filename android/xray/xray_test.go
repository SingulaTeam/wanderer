package xray

import (
	"context"
	"net"
	"testing"

	xnet "github.com/xtls/xray-core/common/net"
	"github.com/xtls/xray-core/transport/internet"
)

type service struct {
	asked  int
	refuse bool
}

func (s *service) Protect(int) bool {
	s.asked++
	return !s.refuse
}

// Every instance dials through one dialer; only the tunnel's sockets to the
// node may leave beside the VPN.
func TestOnlyTheTunnelsSocketsToTheNodeAreProtected(t *testing.T) {
	listen := func() string {
		l, err := net.Listen("tcp4", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { l.Close() })
		return l.Addr().String()
	}
	theNode, other := listen(), listen()
	node = theNode
	t.Cleanup(func() { node = ""; SetProtector(nil) })

	for name, c := range map[string]struct {
		to      string
		sockopt *internet.SocketConfig
		refuse  bool
		asked   int
		fails   bool
	}{
		"the tunnel, to the node":           {to: theNode, asked: 1},
		"the tunnel, refused":               {to: theNode, refuse: true, asked: 1, fails: true},
		"the relay, to a front on the node": {to: theNode, sockopt: &internet.SocketConfig{Mark: relayMark}},
		"anything else":                     {to: other},
	} {
		t.Run(name, func(t *testing.T) {
			s := &service{refuse: c.refuse}
			SetProtector(s)
			dest, err := xnet.ParseDestination("tcp:" + c.to)
			if err != nil {
				t.Fatal(err)
			}
			conn, err := new(dialer).Dial(context.Background(), nil, dest, c.sockopt)
			if (err != nil) != c.fails {
				t.Fatalf("dialling: %v", err)
			}
			if conn != nil {
				conn.Close()
			}
			if s.asked != c.asked {
				t.Errorf("protected %d sockets, want %d", s.asked, c.asked)
			}
		})
	}
}
