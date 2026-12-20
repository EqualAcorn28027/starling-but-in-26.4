//! Handshake state: ClientIntentionPacket.
use crate::{
    buf::{StrN, UShort, VarInt},
    packet, packet_enum,
};

/// ClientIntentionPacket ids.
pub const STATUS: i32 = 1;
pub const LOGIN: i32 = 2;
pub const TRANSFER: i32 = 3;

// Vanilla 26.4 widened the host to 1024 bytes and lets a server address
// carry URI-like parameters after a `?` (`ClientIntentionPacket.MAX_HOST_LENGTH`).
packet!(Intention {
    protocol: i32 => VarInt,
    host: String => StrN<1024>,
    port: u16 => UShort,
    intent: i32 => VarInt,
});

packet_enum!(Serverbound, crate::ids::handshake::serverbound { Intention(Intention) = INTENTION });

/// The host limit a server behind a proxy reads the handshake with: `Short.MAX_VALUE`, as Paper does with proxy
/// forwarding on, for the data a proxy puts after the host (Floodgate's). [`Intention`]'s own codec has vanilla's
/// 1024.
pub const PROXY_HOST_LIMIT: usize = 32767;

/// The handshake with its host read up to `host_limit` characters; anything but an intention, or bytes left
/// over, is an error.
pub fn decode_intention(id: i32, payload: &[u8], host_limit: usize) -> crate::Result<Intention> {    if id != crate::ids::handshake::serverbound::INTENTION {
        return Err(crate::Error::new(format!(
            "expected a handshake, got packet {id}"
        )));
    }
    let mut r = crate::buf::Reader::new(payload);
    let intention = Intention {
        protocol: r.varint()?,
        host: r.string(host_limit)?,
        port: r.u16()?,
        intent: r.varint()?,
    };
    if r.remaining() != 0 {
        return Err(crate::Error::new(format!(
            "packet {id} (Serverbound) was larger than expected: {} extra bytes",
            r.remaining()
        )));
    }
    Ok(intention)
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.

// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::round_trip;

    #[test]
    fn intention_bytes() {
        let p = Serverbound::Intention(Intention {
            protocol: 778,
            host: "localhost".into(),
            port: 25565,
            intent: LOGIN,
        });
        let body = p.encode();
        assert_eq!(body[0], 0);
        assert_eq!(&body[1..3], &[0x8A, 0x06]);
        assert_eq!(&body[body.len() - 3..], &[0x63, 0xdd, 2]);
        crate::packets::round_trip(p, Serverbound::encode, Serverbound::decode);
    }

    #[test]
    fn a_proxy_host_may_be_longer_than_vanillas() {
        let long = "a".repeat(PROXY_HOST_LIMIT);
        let p = Intention {
            protocol: 778,
            host: long,
            port: 25565,
            intent: LOGIN,
        };
        let body = Serverbound::Intention(p.clone()).encode();
        let (id, payload) = (i32::from(body[0]), &body[1..]);
        assert!(
            Serverbound::decode(id, payload).is_err(),
            "vanilla's limit is 1024"
        );
        assert_eq!(decode_intention(id, payload, PROXY_HOST_LIMIT).unwrap(), p);
        assert!(decode_intention(id, payload, 1024).is_err());
        let over = Serverbound::Intention(Intention {
            host: "a".repeat(PROXY_HOST_LIMIT + 1),
            ..p
        })
        .encode();
        assert!(decode_intention(id, &over[1..], PROXY_HOST_LIMIT).is_err());
    }

    /// A host with URI-like parameters (`?key=value&flag`), vanilla 26.4's new
    /// `ClientIntentionPacket` host format, fits the packet.
    #[test]
    fn a_host_may_carry_parameters() {
        for host in [
            "example.com?key1=value2&flag&_id=@other".to_string(),
            format!("example.com?{}", "k=v&".repeat(200)),
        ] {
            assert!(host.len() <= 1024);
            round_trip(
                Serverbound::Intention(Intention {
                    protocol: 778,
                    host,
                    port: 25565,
                    intent: LOGIN,
                }),
                Serverbound::encode,
                Serverbound::decode,
            );
        }
    }

    /// Vanilla 26.4's host limit is 1024: 1024 fits, 1025 does not.
    #[test]
    fn the_host_limit_is_1024() {
        let fits = Intention {
            protocol: 778,
            host: "a".repeat(1024),
            port: 25565,
            intent: LOGIN,
        };
        round_trip(
            Serverbound::Intention(fits.clone()),
            Serverbound::encode,
            Serverbound::decode,
        );
        let over = Intention {
            host: "a".repeat(1025),
            ..fits
        };
        let body = Serverbound::Intention(over).encode();
        assert!(Serverbound::decode(0, &body[1..]).is_err());
    }
}
