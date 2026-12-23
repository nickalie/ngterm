---
worth: maybe
where: crates/ngterm-core/src/remote/this_machine.rs
added: 2026-12-23
---
# A Linux machine that binds to any address does not know its own addresses

The check for this machine (`owns_address`) binds a socket to an address to learn if this machine has it. With
`net.ipv4.ip_nonlocal_bind=1` or `net.ipv6.ip_nonlocal_bind=1`, each bind succeeds. The check then takes no address as
its own. Thus an entry of `remotes.conf` with the LAN address of this machine stays in the host pickers, and
`remote list` does not mark it. The host name and loopback still match. The check never hides another host.

The setting is for servers with a floating address (keepalived, HAProxy), and it is unusual on a desktop. The result is
only one more row in a picker. Thus the task did not keep the code for it.

Possible fix: read the addresses of the interfaces, as upstream does (`HostIdentity.interfaceAddresses`), on each OS. The
source address of a connected UDP socket is not enough: it misses a second address in one subnet.

Reported in the revmux review of task #2154 (remote list and session new --remote options), round 1.
