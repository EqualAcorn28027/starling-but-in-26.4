//! Login state: offline/online hello, the X25519 key exchange, connection
//! options and the finished game profile. Vanilla 26.4: encryption and
//! compression are applied only after the client acknowledges the packet that
//! carried them (`ConnectionOptionsPacket`).
use crate::{
    buf::{
        Bool, Bytes, Codec, FixedBytes, Ident, Long, Opt, Reader, RestN, Str, StrN, Uuid, VarInt,
        Writer,
    },
    packet, packet_enum,
    packets::Empty,
};
type CodecResult<T> = std::result::Result<T, crate::Error>;

packet!(
    /// com.mojang.authlib.properties.Property.
    Property {
        name: String => StrN<64>,
        value: String => Str,
        signature: Option<String> => Opt<StrN<1024>>,
    }
);
packet!(
    /// ByteBufCodecs.GAME_PROFILE.
    GameProfile {
        uuid: u128 => Uuid,
        name: String => StrN<16>,
        // ByteBufCodecs.GAME_PROFILE_PROPERTIES: at most 16.
        properties: Vec<Property> => crate::buf::ListN<Property, 16>,
    }
);
packet!(Disconnect { reason_json: String => StrN<262144> });
packet!(ServerHello { name: String => StrN<16>, uuid: u128 => Uuid });

// `ClientboundKeyPacket`: vanilla 26.4's key establishment. The server offers
// an X25519 (XDH) public key in X.509 `SubjectPublicKeyInfo` form and a salt;
// there is no verify token any more — the client answers with its own X25519
// public key and an HMAC signature over the exchange (`ServerboundKeyPacket`).
packet!(Key {
    salt: i64 => Long,
    server_id: String => StrN<20>,
    public_key: Vec<u8> => Bytes,
    should_authenticate: bool => Bool,
});
/// `ServerboundKeyPacket.KEY_SIGNATURE_SIZE`: the client's HMAC over the
/// session key schedule (`SessionKeys.computeIntegrityDigest`).
pub const KEY_SIGNATURE_SIZE: usize = 32;
/// `ServerboundKeyPacket`: `X509_XDH_PUBLIC_KEY` then a fixed 32-byte signature.
pub struct ServerKeyCodec;
impl Codec<ServerKey> for ServerKeyCodec {
    fn read(r: &mut Reader) -> CodecResult<ServerKey> {
        Ok(ServerKey {
            client_key: Bytes::read(r)?,
            signature: FixedBytes::<KEY_SIGNATURE_SIZE>::read(r)?,
        })
    }
    fn write(v: &ServerKey, w: &mut Writer) {
        Bytes::write(&v.client_key, w);
        FixedBytes::<KEY_SIGNATURE_SIZE>::write(&v.signature, w);
    }
}
/// The client's side of the key exchange (`ServerboundKeyPacket`).
#[derive(Clone, Debug, PartialEq)]
pub struct ServerKey {
    /// The client's X25519 public key, X.509 `SubjectPublicKeyInfo` encoded.
    pub client_key: Vec<u8>,
    /// `SessionKeys.computeIntegrityDigest()`.
    pub signature: [u8; KEY_SIGNATURE_SIZE],
}
packet!(LoginFinished {
    profile: GameProfile => GameProfile,
    session: u128 => Uuid,
    options: u8 => crate::buf::UByte,
});
packet!(Compression { threshold: i32 => VarInt });
// `ClientboundApplyOptionsPacket`: apply encryption (bit 0) and/or compression
// (bit 1); the client answers with `OptionsApplied` before either side's
// outbound cipher sees another packet.
packet!(ApplyOptions { options: u8 => crate::buf::UByte });
/// `ConnectionOptionsPacket.FLAG_ENCRYPTION`.
pub const FLAG_ENCRYPTION: u8 = 1;
/// `ConnectionOptionsPacket.FLAG_COMPRESSION`.
pub const FLAG_COMPRESSION: u8 = 2;
/// `ConnectionOptionsPacket.isEncryption`.
pub fn is_encryption(options: u8) -> bool {
    options & FLAG_ENCRYPTION != 0
}
/// `ConnectionOptionsPacket.isCompression`.
pub fn is_compression(options: u8) -> bool {
    options & FLAG_COMPRESSION != 0
}
/// `ClientboundCustomQueryPacket.MAX_PAYLOAD_SIZE` and `ServerboundCustomQueryAnswerPacket.MAX_PAYLOAD_SIZE`.
pub const MAX_QUERY_PAYLOAD: usize = 1_048_576;
packet!(CustomQuery {
    transaction: i32 => VarInt,
    channel: String => Ident,
    data: Vec<u8> => RestN<MAX_QUERY_PAYLOAD>,
});
packet!(CookieRequest { key: String => Ident });

packet_enum!(Clientbound, crate::ids::login::clientbound {
    Disconnect(Disconnect) = LOGIN_DISCONNECT,
    Key(Key) = KEY,
    LoginFinished(LoginFinished) = LOGIN_FINISHED,
    Compression(Compression) = SETUP_COMPRESSION,
    CustomQuery(CustomQuery) = CUSTOM_QUERY,
    CookieRequest(CookieRequest) = COOKIE_REQUEST,
    ApplyOptions(ApplyOptions) = APPLY_OPTIONS,
});

packet!(CustomQueryAnswer {
    transaction: i32 => VarInt,
    payload: Option<Vec<u8>> => Opt<RestN<MAX_QUERY_PAYLOAD>>,
});
packet!(CookieResponse { key: String => Ident, payload: Option<Vec<u8>> => Opt<crate::buf::BytesN<{ super::configuration::MAX_COOKIE }>> });

packet_enum!(Serverbound, crate::ids::login::serverbound {
    Hello(ServerHello) = HELLO,
    Key(ServerKey) = KEY => ServerKeyCodec,
    CustomQueryAnswer(CustomQueryAnswer) = CUSTOM_QUERY_ANSWER,
    LoginAcknowledged(Empty) = LOGIN_ACKNOWLEDGED,
    CookieResponse(CookieResponse) = COOKIE_RESPONSE,
    OptionsApplied(Empty) = OPTIONS_APPLIED,
});

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for ServerKey {
    fn owned_heap_bytes(&self) -> usize {
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(&self.client_key))
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_and_profile_properties_keep_vanillas_caps() {
        use crate::buf::{Reader, Writer};
        let response = |n: usize| {
            let mut w = Writer::new();
            w.string("a:b");
            w.bool(true);
            w.byte_array(&vec![7; n]);
            w.data
        };
        let read = |data: &[u8]| {
            <CookieResponse as crate::buf::Codec<CookieResponse>>::read(&mut Reader::new(data))
        };
        assert!(read(&response(5120)).is_ok());
        assert!(read(&response(5121)).is_err());
        let profile = |n: usize| GameProfile {
            uuid: 1,
            name: "Kim".into(),
            properties: (0..n)
                .map(|i| Property {
                    name: format!("p{i}"),
                    value: String::new(),
                    signature: None,
                })
                .collect(),
        };
        let bytes = |p: &GameProfile| {
            let mut w = Writer::new();
            <GameProfile as crate::buf::Codec<GameProfile>>::write(p, &mut w);
            w.data
        };
        let read = |data: &[u8]| {
            <GameProfile as crate::buf::Codec<GameProfile>>::read(&mut Reader::new(data))
        };
        assert!(read(&bytes(&profile(16))).is_ok());
        assert!(read(&bytes(&profile(17))).is_err());
    }
    use crate::packets::round_trip;

    #[test]
    fn login_round_trips() {
        let profile = GameProfile {
            uuid: crate::crypto::offline_uuid("Horizon"),
            name: "Horizon".into(),
            properties: vec![Property {
                name: "textures".into(),
                value: "e30=".into(),
                signature: None,
            }],
        };
        for p in [
            Clientbound::Disconnect(Disconnect {
                reason_json: "{\"text\":\"bye\"}".into(),
            }),
            Clientbound::Key(Key {
                salt: -1,
                server_id: String::new(),
                // An X25519 SubjectPublicKeyInfo is 44 bytes.
                public_key: vec![7; 44],
                should_authenticate: true,
            }),
            Clientbound::LoginFinished(LoginFinished {
                profile: profile.clone(),
                session: 7,
                options: FLAG_COMPRESSION,
            }),
            Clientbound::Compression(Compression { threshold: 256 }),
            Clientbound::CustomQuery(CustomQuery {
                transaction: 3,
                channel: "velocity:player_info".into(),
                data: vec![1],
            }),
            Clientbound::CookieRequest(CookieRequest { key: "a:b".into() }),
            Clientbound::ApplyOptions(ApplyOptions {
                options: FLAG_ENCRYPTION,
            }),
        ] {
            round_trip(p, Clientbound::encode, Clientbound::decode);
        }
        for p in [
            Serverbound::Hello(ServerHello {
                name: "Horizon".into(),
                uuid: 1,
            }),
            Serverbound::Key(ServerKey {
                client_key: vec![9; 44],
                signature: [8; KEY_SIGNATURE_SIZE],
            }),
            Serverbound::CustomQueryAnswer(CustomQueryAnswer {
                transaction: 3,
                payload: None,
            }),
            Serverbound::LoginAcknowledged(Empty),
            Serverbound::CookieResponse(CookieResponse {
                key: "a:b".into(),
                payload: Some(vec![1]),
            }),
            Serverbound::OptionsApplied(Empty),
        ] {
            round_trip(p, Serverbound::encode, Serverbound::decode);
        }
    }

    /// The client's key signature is exactly 32 bytes on the wire, with no
    /// length prefix (`ByteBufCodecs.fixedSizeByteArray(32)`).
    #[test]
    fn the_key_signature_is_unprefixed_32_bytes() {
        let p = Serverbound::Key(ServerKey {
            client_key: vec![9; 44],
            signature: [0xAB; KEY_SIGNATURE_SIZE],
        });
        let body = p.encode();
        // Packet id 1, the VarInt length (44), 44 key bytes and the 32 signature bytes.
        assert_eq!(body.len(), 78);
        assert_eq!(&body[body.len() - 32..], &[0xAB; 32]);
        let id = crate::ids::login::serverbound::KEY;
        match Serverbound::decode(id, &body[1..]).unwrap() {
            Serverbound::Key(got) => assert_eq!(got.signature, [0xAB; 32]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rejects_trailing_bytes_and_long_names() {
        let mut body = Serverbound::LoginAcknowledged(Empty).encode();
        body.push(0);
        assert!(Serverbound::decode(3, &body[1..]).is_err());
        let long = Serverbound::Hello(ServerHello {
            name: "x".repeat(17),
            uuid: 0,
        })
        .encode();
        assert!(Serverbound::decode(0, &long[1..]).is_err());
        // A 33-byte signature is refused whole.
        let mut key = Serverbound::Key(ServerKey {
            client_key: vec![9; 44],
            signature: [8; KEY_SIGNATURE_SIZE],
        })
        .encode();
        key.push(0);
        assert!(Serverbound::decode(1, &key[1..]).is_err());
    }

    /// `ClientboundCustomQueryPacket` and `ServerboundCustomQueryAnswerPacket` read what is left
    /// of the packet after their fixed fields as the payload, and refuse more than 1048576 bytes
    /// ("Payload may not be larger than 1048576 bytes"); exactly that many is read.
    #[test]
    fn a_login_query_payload_is_at_most_a_mebibyte() {
        const MAX: usize = 1_048_576;
        let query = |n: usize| {
            Clientbound::CustomQuery(CustomQuery {
                transaction: 3,
                channel: "velocity:player_info".into(),
                data: vec![7; n],
            })
            .encode()
        };
        let answer = |n: usize| {
            Serverbound::CustomQueryAnswer(CustomQueryAnswer {
                transaction: 3,
                payload: Some(vec![7; n]),
            })
            .encode()
        };
        let query_id = crate::ids::login::clientbound::CUSTOM_QUERY;
        let answer_id = crate::ids::login::serverbound::CUSTOM_QUERY_ANSWER;
        for n in [0, 1, MAX] {
            match Clientbound::decode(query_id, &query(n)[1..]).unwrap() {
                Clientbound::CustomQuery(q) => assert_eq!(q.data.len(), n),
                other => panic!("{other:?}"),
            }
            match Serverbound::decode(answer_id, &answer(n)[1..]).unwrap() {
                Serverbound::CustomQueryAnswer(a) => {
                    assert_eq!(a.payload.map(|p| p.len()), Some(n));
                }
                other => panic!("{other:?}"),
            }
        }
        // (Not `unwrap_err`: it would print the whole payload if one were read.)
        let Err(too_big) = Clientbound::decode(query_id, &query(MAX + 1)[1..]) else {
            panic!("a query payload one byte over the cap was read");
        };
        assert!(too_big.0.contains("1048576"), "{too_big:?}");
        let Err(too_big) = Serverbound::decode(answer_id, &answer(MAX + 1)[1..]) else {
            panic!("an answer payload one byte over the cap was read");
        };
        assert!(too_big.0.contains("1048576"), "{too_big:?}");
        // An answer with no payload is still read.
        let none = Serverbound::CustomQueryAnswer(CustomQueryAnswer {
            transaction: 3,
            payload: None,
        })
        .encode();
        assert!(Serverbound::decode(answer_id, &none[1..]).is_ok());
    }

    /// The option flags: only the low two bits mean anything.
    #[test]
    fn option_flags_decode() {
        assert!(is_encryption(FLAG_ENCRYPTION));
        assert!(is_compression(FLAG_COMPRESSION));
        assert!(is_encryption(FLAG_ENCRYPTION | FLAG_COMPRESSION));
        assert!(is_compression(FLAG_ENCRYPTION | FLAG_COMPRESSION));
        assert!(!is_encryption(0));
        assert!(!is_compression(0));
        assert!(!is_encryption(FLAG_COMPRESSION));
        assert!(!is_compression(FLAG_ENCRYPTION));
    }
}
