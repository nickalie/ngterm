//! What a server's end tells about its client, on each OS.

use std::io::Write as _;

use super::*;

#[test]
fn a_peer_is_gone_only_after_it_closed() -> io::Result<()> {
    let (server, mut client) = pair()?;
    assert!(!peer_gone(&server), "an idle client");
    client.write_all(b"x")?;
    assert!(!peer_gone(&server), "a client that wrote");
    io::Read::read_exact(&mut &server, &mut [0])?;
    #[cfg(unix)]
    {
        client.shutdown(std::net::Shutdown::Write)?;
        assert!(
            !peer_gone(&server),
            "a client that ended its writes waits for the answer"
        );
    }
    drop(client);
    assert!(peer_gone(&server));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_peer_that_shut_down_both_directions_is_gone_while_its_socket_is_open() -> io::Result<()> {
    for request_is_read in [true, false] {
        let (server, mut client) = pair()?;
        client.write_all(b"x")?;
        if request_is_read {
            io::Read::read_exact(&mut &server, &mut [0])?;
        }
        client.shutdown(std::net::Shutdown::Both)?;
        assert!(peer_gone(&server), "request is read: {request_is_read}");
    }
    Ok(())
}
