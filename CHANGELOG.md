# Changelog

All notable changes to Wanderer are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.9.0] - 2026-12-26

Needs Control Planes and nodes updated since 2026-12-26.

### Added

- IPv6 inside the tunnel: sites and services that have only an IPv6 address
  open through a node that has IPv6. Everything else keeps going over IPv4,
  and IPv6 still never leaves outside the tunnel.
- A start-up screen that says what the app is waiting for. The home screen
  comes once the subscription is known, so nothing can be pressed too early.
- Wanderer says when a newer version is out. One that differs only in the last
  number can wait; any other is needed, as this version may no longer connect
  to the network. It asks GitHub at start-up and once a day; "Update" opens
  the website's downloads. It installs nothing by itself, and never stops you
  from connecting.
- "Another node" on the connected screen moves to a different node of the same
  route. It shows when there is one.

### Changed

- A connection counts as working only once about 64 KB has come through it, not
  just a short answer. A network that lets a connection start and then freezes
  it is noticed, and Wanderer moves on. While connected this is checked again
  when much is sent and little comes back.
- A node that carried no traffic is tried last for 6 hours, on the network it
  failed on, also after disconnecting or restarting the app. With no other
  node, it is still taken.
- Connecting waits for the node alone: what the day's anonymous proof is made
  from is read, and the proof made, while the app starts, and kept for the day.
  Slots added to a subscription work at once.
- The app asks the RPC node for far less: some forty requests before a
  connection became ten or so, and the thirty-odd behind the subscription, every
  half a minute, three.
- While connecting, Wanderer says what it is waiting for: a node being chosen,
  its session, which way to the node of how many, the check of the traffic;
  and, when it starts over, why.
- The ways to a node — its covers, over raw TCP and over xHTTP — are tried
  overlapping, before the tunnel goes up, and it goes up on the first that
  works. Where the likeliest one is blocked this takes a few seconds, and a
  node that carries nothing is left after about 10 seconds instead of 50 when
  the route could begin at another.
- "Disconnect" frees the subscription's connection at once, for this device or
  another. One a device left without a word is free after a minute, and
  Wanderer waits for it.
- Every ping of a connection goes through the tunnel, and none is sent while
  it is down.
- A way to a node that got nothing through is tried last on the next attempt.
- A Control Plane with a front is contacted at its own endpoint only when the
  front does not answer.
- Control Planes' addresses are kept between runs and refreshed through the
  tunnel; their names are looked up outside it only when no address is kept
  or none of the kept ones answers.
- Names looked up outside the tunnel are asked over DNS-over-HTTPS, of the
  resolver in the settings, or Cloudflare if that one is plain DNS. The
  system's DNS is asked only if it does not answer within 3 seconds.
- A node is reached only at the IPv4 address it gives. The Network Guard no
  longer lets any DNS query out beside the tunnel.
- The route can be edited only once the list of countries has been read, and
  a list read before is kept when reading it again fails.
- When the subscription cannot be read, the home screen says so, and reads it
  again every 5 seconds instead of every 30.

### Fixed

- The subscription could be asked for a moment too early at start-up, which
  left the button disabled for half a minute.
- "Try again" after a failed start left the wallet signed out until the app was
  restarted.

## [0.8.3] - 2026-12-17

### Added

- Android: a shared connection's QR code is read in the app. "Scan QR
  code" in "Connect by link" opens the camera and connects as soon as it
  reads the code; a camera app only copied the `singula://` link. The scanner
  is ML Kit's, and its model is installed with the app rather than on the
  first scan. The camera is asked for on the first scan, and is optional: a
  device without one still installs Wanderer.
- Android: "Paste" puts a copied link into the field with one tap.

## [0.8.2] - 2026-12-17

### Changed

- Wanderer is ready as soon as one Control Plane answers; the rest are added
  as they answer, so a Control Plane that is down no longer holds the start
  for its whole timeout. A Control Plane that answers through its front is
  taken at once, without waiting for its direct endpoint.
- Choosing a route waits for the Control Planes that answer, not for the
  silent ones: the others have a moment after the first one lists its nodes.

### Fixed

- "Disconnect" shows at once: the button turns into "Disconnecting…" while
  the attempt under way ends. An attempt still choosing its route stops at
  once; one already asking for a session finishes first, and the session is
  closed.
- The connected screen fits its window again. Since 0.8.0 the Share button
  made it too tall, and the layout squeezed the orbits out of round, threw
  the satellite off them and made the screen flicker as the counters
  ticked. Share now sits beside the session time, and on a short screen the
  orbits are scaled down whole.
## [0.8.1] - 2026-12-16

The first published build of 0.8.0's changes: 0.8.0 was tagged, but its
Windows package did not build, and nothing was released.

### Changed

- Singula Rust SDK 0.5.1. An identity registered after activation joins the
  subscriber set rights are proven against; Wanderer registers identities at
  activation, which was not affected.

### Fixed

- The Windows package builds again: fetching Xray and Wintun no longer needs
  `unzip`, which GitHub's Windows runners stopped shipping.

## [0.8.0] - 2026-12-16

Sessions settle directly on chain, five minutes at a time (Singula Rust SDK
0.5.0). Control Planes that settle directly take them; earlier ones do not.

### Added

- Share: a connection, every hop of it, as a QR code and a
  `singula://share/…` link. Another device with Wanderer connects through it
  with no subscription of its own, while the sharer stays connected; on a
  phone the link opens Wanderer.
- Connect by a link, from the home screen.
- A proxy for the local network: SOCKS5 and HTTP at one of the device's
  private addresses, behind a generated user name and password, with a QR
  code of its address. The local network stays reachable while it is on; on
  Windows a firewall rule admits the local subnet to its ports.
- The notice when the network closed a connection for keeping over its
  traffic limit.

### Changed

- A session whose acknowledgements stopped most likely met another of the
  person's devices on its slot: Wanderer moves to another slot, and stops
  only once every slot has been taken in turn.
- The node is no longer blamed for a session it closed for want of
  acknowledged receipts.

### Fixed

- A route of several hops now asks the DNS resolver chosen in the settings;
  the hops after the first fell back to the default.

### Removed

- The notices for closes the network no longer makes: idle, pings not
  growing, another session on the slot, the node not counting time.

## [0.7.0] - 2026-12-07

Right keys are Ed25519 (Singula Rust SDK 0.4.0). Control Planes from
singula-star f243d1e on take them; earlier ones do not.

### Changed

- The key each slot's day is delegated to is Ed25519, and every key and
  signature Wanderer sends names its scheme.
- A slot that used a wallet delegation asks the wallet to sign it once
  more: delegations kept by 0.6 are of the old key type.

### Security

- `serde_json` 1.0.154 → 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650).

## [0.6.0] - 2026-12-07

Connects to the Singula network's Control Planes from 2026-12-07 on, which
settle the shared journal on chain. Wanderer 0.5 no longer connects to them.

### Changed

- Connections run on the journal settlement (Singula Rust SDK 0.3.0): the
  Control Plane a connection was opened at acknowledges each of its pings,
  and the node is paid from those acknowledgements.
- When a connection's Control Plane stops acknowledging it, Wanderer
  reconnects through another Control Plane. When a Control Plane admits no
  new connections for now, Wanderer takes a node at another one. Meanwhile
  the app says it is moving the connection to another part of the network.

### Security

- `pin-project-lite` 0.2.17 → 0.2.19: 0.2.17 was yanked.

## [0.5.1] - 2026-11-25

### Security

- `url` 2.5.8 → 2.5.9 (RUSTSEC-2026-0592), through the SDK's HTTP client.
- `cookie` 0.18.2 → 0.18.3 (RUSTSEC-2026-0594), through Tauri.

### Added

- A DNS setting, in the advanced mode: Cloudflare, Google, Quad9 or a
  resolver of one's own, by address, over DNS-over-HTTPS (`https://`) or
  plain DNS. Queries go through the tunnel either way; over plain DNS the
  exit node sees each name, and the app says so. Cloudflare stays the
  default.

### Fixed

- A connection of one hop to a country reaches that country's nodes wherever
  they are connected. Wanderer asked the fastest Control Plane for a node in
  the country, and a session on a right opens only at the Control Plane its
  node is connected to, so a country whose nodes were on another Control
  Plane was refused as having none. Wanderer now chooses the node and its
  Control Plane together from every Control Plane's list, as it already did
  for routes of several hops; the same goes for the node chosen after one
  failed.
- Falling back to another cover now reaches it. A node without a reverse
  proxy serves each cover on a port of its own, and Wanderer tried every
  cover on the port of the one the node chose, where the others are not
  served. Each cover is tried on the port the node names for it (Singula Rust
  SDK 0.2.3); a node that names none is tried on its chosen cover only.

## [0.5.0] - 2026-11-21

### Security

- `rustix` 1.1.5 → 1.1.6 (RUSTSEC-2026-0486), in the service and through
  Tauri's single-instance plugin.

### Changed

- Connections run on the Singula network's shared journal (Singula Rust SDK
  0.2.2): each connection of the subscription proves its day once and is kept
  by pings the Control Planes record together. Connections no longer wait
  for a session that just ended to let go.
- When the network closes a connection, Wanderer reconnects on its own and,
  once connected again, says what happened in a banner on the home screen:
  the node stopped counting time (Wanderer moves to another node), the
  connection stopped reaching the network, its details were used from
  several places, or another of the person's devices held that connection
  of the subscription. Routine closes, such as after a long idle, are only
  logged.
- When every connection of the subscription is held by the person's other
  devices, Wanderer stops and says so instead of taking one from them.
- A route needs one connection of the subscription per hop; a route longer
  than the subscription allows is refused with that reason.
- CI runs the tests that need a real Xray and nftables, and the leak test;
  a release is published only when every check passes on the tagged commit.

## [0.4.4] - 2026-11-06

### Changed

- The price of each Orbit size is read from the subscription contract
  (`mintCost`), so a running promotion's discount is shown and paid.
- Built on the published Singula Rust SDK, 0.1.0, instead of a local copy.
- Android: one APK per architecture — arm64, armv7 and x86_64 — instead of
  arm64 alone. With a release key (`keystore.properties`) they are release
  builds signed with it, each checked before it is published; without one,
  debug builds named as such.

### Added

- The repository is public, under the Mozilla Public License 2.0.

## Earlier versions

0.1.0 to 0.4.3 were released before the repository was public.

[Unreleased]: https://github.com/SingulaTeam/wanderer/compare/v0.9.0...HEAD
[0.9.0]: https://github.com/SingulaTeam/wanderer/compare/v0.8.3...v0.9.0
[0.8.3]: https://github.com/SingulaTeam/wanderer/compare/v0.8.2...v0.8.3
[0.8.2]: https://github.com/SingulaTeam/wanderer/compare/v0.8.1...v0.8.2
[0.8.1]: https://github.com/SingulaTeam/wanderer/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/SingulaTeam/wanderer/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/SingulaTeam/wanderer/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/SingulaTeam/wanderer/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/SingulaTeam/wanderer/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/SingulaTeam/wanderer/compare/v0.4.4...v0.5.0
[0.4.4]: https://github.com/SingulaTeam/wanderer/releases/tag/v0.4.4
