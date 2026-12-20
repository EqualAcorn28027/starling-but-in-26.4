//! Vanilla 26.4's login key establishment, ported from
//! `net.minecraft.util.crypto.{SessionKeyExchange, SessionKeys, SessionCommonInfo,
//! PublicPeerInfo, StreamCryptoUtils}` (the server jar's decompiled sources).
//!
//! Both sides run an X25519 (XDH) agreement on fresh keys, then an
//! HKDF-SHA256 schedule derives four keys: one AES-128 key per direction and
//! two HMAC-SHA256 keys (one the Mojang session server authenticates with, one
//! the client signs the exchange with). The connection's AES/CFB8 IVs come
//! from a Java `Random` seeded with the signature's `Arrays.hashCode`.
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// `SessionKeyExchange.DEFAULT_SERVER_SIDE`.
pub const SERVER_SIDE: Side = Side::A;
/// `SessionKeyExchange.DEFAULT_CLIENT_SIDE`.
pub const CLIENT_SIDE: Side = Side::B;
/// The stream cipher's key size (`StreamCryptoUtils.STREAM_ALGORITHM_KEY_SIZE`).
pub const STREAM_KEY_SIZE: usize = 16;
/// `ServerboundKeyPacket`'s signature size.
pub const SIGNATURE_SIZE: usize = 32;
/// `SessionKeys.DIGEST_SEPARATOR` (`'+'`).
const SEPARATOR: u8 = 43;

/// `SessionKeyExchange.Side`: who is peer A in the schedule's labels.
/// The server defaults to A, the client to B.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    A,
    B,
}

/// The fixed salt HKDF mixes in: three longs, big-endian (`SessionKeyExchange.SALT`
/// over `3195254534265565831`, `8302438179253405948`, `6794457759077931664`).
const HKDF_SALT: [u8; 24] = [
    0x2c, 0x57, 0xd3, 0x11, 0xd9, 0xda, 0xf2, 0x87, 0x73, 0x38, 0x2f, 0x89, 0x2c, 0x0a, 0x48,
    0xfc, 0x5e, 0x4a, 0xc3, 0x55, 0x53, 0x3c, 0x9a, 0x90,
];

/// A peer's identity in the schedule: its X25519 public key in X.509
/// `SubjectPublicKeyInfo` form and its name (`PublicPeerInfo`).
#[derive(Clone, Debug)]
pub struct PublicPeerInfo {
    /// The raw 32-byte X25519 key; `encoded` is its X.509 form.
    pub raw_public: [u8; 32],
    pub name: String,
}

impl PublicPeerInfo {
    pub fn new(encoded: &[u8], name: impl Into<String>) -> Result<Self, String> {
        Ok(Self {
            raw_public: decode_x25519_spki(encoded)?,
            name: name.into(),
        })
    }

    /// `PublicKey.getEncoded()`: the 44-byte X.509 SPKI.
    pub fn encoded(&self) -> [u8; 44] {
        encode_x25519_spki(&self.raw_public)
    }

    /// `PublicPeerInfo.addToDigest`: name UTF-8, separator, encoded key.
    fn add_to_digest(&self, mac: &mut Hmac<Sha256>) {
        mac.update(self.name.as_bytes());
        mac.update(&[SEPARATOR]);
        mac.update(&self.encoded());
    }
}

/// `SessionCommonInfo`: the protocol version, the server's salt and whether
/// Mojang authentication was asked for.
#[derive(Clone, Copy, Debug)]
pub struct SessionCommonInfo {
    pub protocol_version: i32,
    pub salt: i64,
    pub authentication_requested: bool,
}

impl SessionCommonInfo {
    /// `SessionCommonInfo.addToDigest`: version (big-endian int), separator,
    /// salt (big-endian long), separator, 1 when authentication was requested
    /// else 2.
    fn add_to_digest(&self, mac: &mut Hmac<Sha256>) {
        mac.update(&self.protocol_version.to_be_bytes());
        mac.update(&[SEPARATOR]);
        mac.update(&self.salt.to_be_bytes());
        mac.update(&[SEPARATOR]);
        mac.update(&[if self.authentication_requested { 1 } else { 2 }]);
    }
}

/// An X25519 key pair; `public` is the raw 32 bytes.
#[derive(Clone)]
pub struct KeyPair {
    secret: x25519_dalek::StaticSecret,
    pub public: [u8; 32],
}

impl KeyPair {
    /// `SessionKeyExchange.createKeyPair`: a fresh X25519 pair.
    pub fn generate() -> Self {
        let mut seed = [0u8; 32];
        super::random_bytes(&mut seed).expect("no secure random source");
        Self::from_seed(seed)
    }

    /// A pair from an exact seed (tests use this).
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let secret = x25519_dalek::StaticSecret::from(seed);
        let public = x25519_dalek::PublicKey::from(&secret);
        Self {
            secret,
            public: public.to_bytes(),
        }
    }

    /// `SessionKeyExchange.publicKey()`: the X.509 SPKI form.
    pub fn encoded(&self) -> [u8; 44] {
        encode_x25519_spki(&self.public)
    }
}

/// The 44-byte X.509 `SubjectPublicKeyInfo` an X25519 key always serializes to:
/// a fixed 12-byte prefix, then the raw 32 bytes.
pub fn encode_x25519_spki(raw: &[u8; 32]) -> [u8; 44] {
    let mut out = [0; 44];
    out[..12].copy_from_slice(&[
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
    ]);
    out[12..].copy_from_slice(raw);
    out
}

/// Reads the raw 32 bytes out of an X.509 SPKI, refusing anything that is not
/// an X25519 key (vanilla throws "Wrong curve parameters").
pub fn decode_x25519_spki(encoded: &[u8]) -> Result<[u8; 32], String> {
    if encoded.len() != 44 || encoded[..12] != [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00] {
        return Err("Wrong curve parameters".into());
    }
    let mut raw = [0; 32];
    raw.copy_from_slice(&encoded[12..]);
    Ok(raw)
}

/// The four keys HKDF derives (`SessionKeys`).
pub struct SessionKeys {
    pub common: SessionCommonInfo,
    pub peer_a: PublicPeerInfo,
    pub peer_b: PublicPeerInfo,
    /// AES-128, A side's outbound / B side's inbound.
    pub stream_a_to_b: [u8; STREAM_KEY_SIZE],
    /// AES-128, B side's outbound / A side's inbound.
    pub stream_b_to_a: [u8; STREAM_KEY_SIZE],
    /// The HMAC key the Mojang session server exchange authenticates with.
    pub auth_signature: [u8; 32],
    /// The HMAC key the wire signature and IVs come from.
    pub integrity_signature: [u8; 32],
}

/// The schedule's label parts (`connectionParams` / `authParams`).
fn connection_params(common: &SessionCommonInfo, peer_a: &PublicPeerInfo, peer_b: &PublicPeerInfo) -> String {
    format!(
        "a={};b={};protocol={}",
        peer_a.name, peer_b.name, common.protocol_version
    )
}

fn auth_params(peer_a: &PublicPeerInfo, peer_b: &PublicPeerInfo) -> String {
    format!("a={};b={}", peer_a.name, peer_b.name)
}

/// One side of the exchange (`SessionKeyExchange`).
pub struct SessionKeyExchange {
    pub common: SessionCommonInfo,
    own_side: Side,
    own_name: String,
    own_key_pair: KeyPair,
}

impl SessionKeyExchange {
    /// The server's side: `ServerSideFactory.createServerSide` with a fresh
    /// key pair and an externally chosen salt (a rekeying factory replaces
    /// keys after `min_rekey_time_ms`; Horizon servers keep their own
    /// lifetimes, so the salt's nonce mixing lives with the caller).
    pub fn server_side(
        common: SessionCommonInfo,
        server_name: impl Into<String>,
        key_pair: KeyPair,
    ) -> Self {
        Self {
            common,
            own_side: SERVER_SIDE,
            own_name: server_name.into(),
            own_key_pair: key_pair,
        }
    }

    /// The client's side: `SessionKeyExchange.createClientSide`.
    pub fn client_side(
        common: SessionCommonInfo,
        client_name: impl Into<String>,
        key_pair: KeyPair,
    ) -> Self {
        Self {
            common,
            own_side: CLIENT_SIDE,
            own_name: client_name.into(),
            own_key_pair: key_pair,
        }
    }

    /// `SessionKeyExchange.publicKey()`: the X.509 SPKI form.
    pub fn encoded_public(&self) -> [u8; 44] {
        self.own_key_pair.encoded()
    }

    /// `SessionKeyExchange.createSessionKeys`: agree on X25519 and derive the
    /// schedule. Both sides must pass the *peer's* info; A and B are picked by
    /// [`SERVER_SIDE`] / [`CLIENT_SIDE`].
    pub fn create_session_keys(&self, peer: PublicPeerInfo) -> Result<SessionKeys, String> {
        let own = PublicPeerInfo {
            raw_public: self.own_key_pair.public,
            name: self.own_name.clone(),
        };
        let (peer_a, peer_b) = match self.own_side {
            Side::A => (own, peer),
            Side::B => (peer, own),
        };
        // X25519 agreement, then the HKDF schedule below.
        let shared = self.own_key_pair.secret.diffie_hellman(&x25519_dalek::PublicKey::from(
            match self.own_side {
                Side::A => peer_b.raw_public,
                Side::B => peer_a.raw_public,
            },
        ));
        derive_schedule(shared.as_bytes(), self.common, peer_a, peer_b)
    }
}

/// The HKDF-SHA256 schedule both sides run on the same X25519 shared secret
/// (`createSessionKeys`'s KDF block): extract with the packet's 8-byte salt
/// then the fixed 24-byte one; expand the four labeled keys.
fn derive_schedule(
    shared: &[u8],
    common: SessionCommonInfo,
    peer_a: PublicPeerInfo,
    peer_b: PublicPeerInfo,
) -> Result<SessionKeys, String> {
    let connection = connection_params(&common, &peer_a, &peer_b);
    let auth = auth_params(&peer_a, &peer_b);
    let mut salt = Vec::with_capacity(32);
    salt.extend_from_slice(&common.salt.to_be_bytes());
    salt.extend_from_slice(&HKDF_SALT);
    let hkdf = Hkdf::<Sha256>::new(Some(&salt), shared);
    let derive = |info: &str, len: usize| -> Result<Vec<u8>, String> {
        let mut out = vec![0; len];
        hkdf.expand(info.as_bytes(), &mut out)
            .map_err(|e| e.to_string())?;
        Ok(out)
    };
    let stream_a_to_b = derive(&format!("a_to_b;{connection}"), STREAM_KEY_SIZE)?;
    let stream_b_to_a = derive(&format!("b_to_a;{connection}"), STREAM_KEY_SIZE)?;
    let auth_signature = derive(&format!("authenticate;{auth}"), 32)?;
    let integrity_signature = derive(&format!("verify;{auth}"), 32)?;
    Ok(SessionKeys {
        common,
        peer_a,
        peer_b,
        stream_a_to_b: stream_a_to_b.try_into().unwrap(),
        stream_b_to_a: stream_b_to_a.try_into().unwrap(),
        auth_signature: auth_signature.try_into().unwrap(),
        integrity_signature: integrity_signature.try_into().unwrap(),
    })
}

impl SessionKeys {
    /// `SessionKeys.inboundStreamKey`.
    pub fn inbound_stream_key(&self, own: Side) -> &[u8; STREAM_KEY_SIZE] {
        match own {
            Side::A => &self.stream_b_to_a,
            Side::B => &self.stream_a_to_b,
        }
    }

    /// `SessionKeys.outboundStreamKey`.
    pub fn outbound_stream_key(&self, own: Side) -> &[u8; STREAM_KEY_SIZE] {
        match own {
            Side::A => &self.stream_a_to_b,
            Side::B => &self.stream_b_to_a,
        }
    }

    /// `SessionKeys.peerInfo`.
    pub fn peer_info(&self, own: Side) -> &PublicPeerInfo {
        match own {
            Side::A => &self.peer_a,
            Side::B => &self.peer_b,
        }
    }

    /// `SessionKeys.computeKeysAuthenticationDigest`: HMAC over A's encoded
    /// key, separator, B's encoded key; the first 25 bytes, Base32-hex encoded
    /// (what the Mojang session server's join call carries).
    pub fn compute_keys_authentication_digest(&self) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.auth_signature).unwrap();
        self.peer_a.add_to_digest(&mut mac);
        mac.update(&[SEPARATOR]);
        self.peer_b.add_to_digest(&mut mac);
        let digest = mac.finalize().into_bytes();
        base32_hex(&digest[..25])
    }

    /// `SessionKeys.computeIntegrityDigest`: HMAC over the common info, then
    /// both peers' names and keys, all separated. The client signs this into
    /// its key packet; the server's comparison must not leak timing
    /// (`MessageDigest.isEqual`), which the caller keeps.
    pub fn compute_integrity_digest(&self) -> [u8; SIGNATURE_SIZE] {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.integrity_signature).unwrap();
        self.common.add_to_digest(&mut mac);
        mac.update(&[SEPARATOR]);
        self.peer_a.add_to_digest(&mut mac);
        mac.update(&[SEPARATOR]);
        self.peer_b.add_to_digest(&mut mac);
        mac.finalize().into_bytes().into()
    }

    /// The AES/CFB8 IVs (`StreamCryptoUtils.IVGenerator(computedSignature)`):
    /// a Java `Random` over the signature's `Arrays.hashCode`, then 16 bytes
    /// server-to-client and 16 client-to-server, in that order.
    pub fn generate_iv_pair(&self) -> ([u8; 16], [u8; 16]) {
        let signature = self.compute_integrity_digest();
        JavaRandom::from_bytes_hash(&signature).iv_pair()
    }
}

/// RFC 4648 Base32 with the hex alphabet (`0-9A-V`), no padding: Apache
/// Commons' `Base32(64, b"0123456789AV...", hexEncodeTable)`.
fn base32_hex(data: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut out = String::new();
    let mut buffer = 0u32;
    let mut bits = 0;
    for &byte in data {
        buffer = (buffer << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// A `java.util.Random` port with only what IV generation needs: the LCG seed
/// scramble and `nextBytes` (`StreamCryptoUtils.IVGenerator` seeds it with
/// `Arrays.hashCode(signature)`).
pub struct JavaRandom(u64);

impl JavaRandom {
    const MULTIPLIER: u64 = 0x5_DEEC_E66D;
    const ADDEND: u64 = 0xB;
    const MASK: u64 = (1 << 48) - 1;

    /// `new Random(seed)` with `Arrays.hashCode(byte[])`'s value: the bytes
    /// fold as `h = 31h + b`, sign-extended, as a Java `int`.
    pub fn from_bytes_hash(bytes: &[u8]) -> Self {
        let mut hash: i32 = 1;
        for &b in bytes {
            hash = hash.wrapping_mul(31).wrapping_add(b as i8 as i32);
        }
        Self::new(hash)
    }

    pub fn new(seed: i32) -> Self {
        let scrambled = ((seed as u64) ^ Self::MULTIPLIER) & Self::MASK;
        Self(scrambled)
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.0 = self
            .0
            .wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::ADDEND)
            & Self::MASK;
        (self.0 >> (48 - bits)) as i32
    }

    fn next_bytes(&mut self, out: &mut [u8]) {
        let mut num_bytes = out.len();
        let mut num_bits = 0;
        let mut rnd = 0i32;
        let mut offset = 0;
        while num_bytes > 0 {
            if num_bits < 8 {
                rnd = self.next(32);
                num_bits = 32;
            }
            let n = num_bytes.min(num_bits / 8);
            num_bits -= n * 8;
            for _ in 0..n {
                out[offset] = rnd as u8;
                rnd >>= 8;
                offset += 1;
                num_bytes -= 1;
            }
        }
    }

    fn iv_pair(&mut self) -> ([u8; 16], [u8; 16]) {
        let mut server_to_client = [0; 16];
        self.next_bytes(&mut server_to_client);
        let mut client_to_server = [0; 16];
        self.next_bytes(&mut client_to_server);
        (server_to_client, client_to_server)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixed HKDF salt is the three `SessionKeyExchange.SALT` longs,
    /// big-endian (`Longs.toByteArray`).
    #[test]
    fn the_hkdf_salt_is_three_big_endian_longs() {
        let mut expected = [0; 24];
        for (i, long) in [
            3195254534265565831i64,
            8302438179253405948,
            6794457759077931664,
        ]
        .into_iter()
        .enumerate()
        {
            expected[i * 8..i * 8 + 8].copy_from_slice(&long.to_be_bytes());
        }
        assert_eq!(HKDF_SALT, expected);
    }

    /// The Java `Random` port matches a JVM oracle: a Java `Random` seeded
    /// with `Arrays.hashCode` of the signature bytes below drew exactly these
    /// two 16-byte blocks (`Ref.java` against the pinned JDK).
    #[test]
    fn java_random_matches_the_jvm_oracle() {
        let signature: [u8; 32] = (0..32)
            .map(|i| (i * 7 + 1) as u8)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let mut random = JavaRandom::from_bytes_hash(&signature);
        let (first, second) = random.iv_pair();
        let expected_first = [
            0xa1, 0x1e, 0x49, 0x5d, 0xee, 0xa8, 0x24, 0x2b, 0x36, 0x3a, 0x25, 0xd5, 0x89, 0x18,
            0x04, 0x16,
        ];
        let expected_second = [
            0xb8, 0x6d, 0x79, 0x29, 0x95, 0xb3, 0x50, 0x29, 0xdf, 0x32, 0xc0, 0x2b, 0x75, 0x39,
            0xad, 0x49,
        ];
        assert_eq!(first, expected_first);
        assert_eq!(second, expected_second);
        // A different digest seeds a different stream (JVM oracle: a digest of
        // `3feb2f0a…`, whose hash is 642280696, drew `eca9b4fc…` first).
        let other: [u8; 32] = [
            0x3f, 0xeb, 0x2f, 0x0a, 0x7b, 0x6e, 0x32, 0xc8, 0x80, 0x9f, 0x7a, 0x25, 0xe0, 0x62,
            0x48, 0xe8, 0xb2, 0xcc, 0x76, 0x65, 0x15, 0x28, 0xa5, 0x24, 0x88, 0x44, 0xb9, 0x11,
            0x73, 0x7d, 0x06, 0xe8,
        ];
        let mut random = JavaRandom::from_bytes_hash(&other);
        let (first, _) = random.iv_pair();
        assert_eq!(
            first,
            [
                0xec, 0xa9, 0xb4, 0xfc, 0xf4, 0xb8, 0x2e, 0x57, 0x90, 0x85, 0x74, 0x7e, 0xbb,
                0x1a, 0x5d, 0xee
            ]
        );
    }

    /// The whole schedule against a JVM oracle (`Ref2.java`, the pinned JDK):
    /// the same X25519 scalars, the same shared secret, the same HKDF keys.
    #[test]
    fn the_schedule_matches_the_jvm_oracle() {
        let scalar_a: [u8; 32] = [
            0x7c, 0x7d, 0x61, 0xbe, 0x99, 0xb4, 0x61, 0xa8, 0xe7, 0xbc, 0x12, 0x99, 0xf1, 0xdb,
            0xa0, 0xc9, 0x12, 0xae, 0x05, 0xf4, 0x0a, 0x16, 0x79, 0x0b, 0x7c, 0xfe, 0x53, 0xcf,
            0x1f, 0x04, 0x07, 0xa5,
        ];
        let pub_a: [u8; 32] = [
            0x2a, 0x69, 0x2e, 0x95, 0x07, 0xee, 0x47, 0x27, 0xbf, 0x1d, 0xde, 0x59, 0xe6, 0xdd,
            0xbb, 0x09, 0x91, 0x1f, 0x2a, 0x2a, 0x99, 0x49, 0x9c, 0xa4, 0xb7, 0x89, 0xb7, 0x7d,
            0x7d, 0x87, 0xcf, 0x2d,
        ];
        let scalar_b: [u8; 32] = [
            0x8b, 0xaa, 0xdb, 0x5f, 0x12, 0xde, 0x70, 0x41, 0x8e, 0x6b, 0x6d, 0xdb, 0x24, 0x99,
            0xb7, 0xd5, 0xa5, 0x35, 0x67, 0xd4, 0x7d, 0xf2, 0xc4, 0xd6, 0x5a, 0x77, 0x13, 0x73,
            0x3b, 0xe5, 0xe8, 0x65,
        ];
        let pub_b: [u8; 32] = [
            0xed, 0xd4, 0xbd, 0x7b, 0x9c, 0x51, 0x37, 0xfc, 0x1a, 0x82, 0xdc, 0x87, 0x65, 0x87,
            0x1f, 0x8d, 0xb4, 0x2a, 0x6e, 0x9a, 0x30, 0x28, 0x28, 0x69, 0x1a, 0xf1, 0x5b, 0xdf,
            0x30, 0xd7, 0x4b, 0x3b,
        ];
        let shared: [u8; 32] = [
            0x18, 0x57, 0x9c, 0x1e, 0xc0, 0x93, 0xea, 0xcc, 0xcb, 0x70, 0xd5, 0x96, 0x8e, 0x36,
            0x99, 0xde, 0x3e, 0x41, 0x00, 0xdb, 0x82, 0x05, 0x7c, 0x57, 0xa9, 0x1a, 0x39, 0x43,
            0x3a, 0x01, 0xb0, 0x1d,
        ];
        // Rust's X25519 agreement on the JVM's scalars gives the JVM's shared secret.
        let from_a = x25519_dalek::StaticSecret::from(scalar_a)
            .diffie_hellman(&x25519_dalek::PublicKey::from(pub_b));
        assert_eq!(from_a.as_bytes(), &shared);
        let from_b = x25519_dalek::StaticSecret::from(scalar_b)
            .diffie_hellman(&x25519_dalek::PublicKey::from(pub_a));
        assert_eq!(from_b.as_bytes(), &shared);
        // And the raw scalars serialize to the JVM's public keys.
        assert_eq!(
            x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(scalar_a)).to_bytes(),
            pub_a
        );
        assert_eq!(
            x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(scalar_b)).to_bytes(),
            pub_b
        );
        // The HKDF schedule on that shared secret gives the JVM's four keys.
        let common = SessionCommonInfo {
            protocol_version: 778,
            salt: -6074560437946605749,
            authentication_requested: true,
        };
        let keys = derive_schedule(
            &shared,
            common,
            PublicPeerInfo {
                raw_public: pub_a,
                name: "server".into(),
            },
            PublicPeerInfo {
                raw_public: pub_b,
                name: "Steve".into(),
            },
        )
        .unwrap();
        assert_eq!(
            keys.stream_a_to_b,
            [
                0x53, 0x5c, 0x55, 0x28, 0x18, 0x74, 0xc5, 0x98, 0xe1, 0x7c, 0xc9, 0x56, 0x25,
                0x55, 0x4c, 0xf2
            ]
        );
        assert_eq!(
            keys.stream_b_to_a,
            [
                0xcf, 0x4e, 0xa4, 0xc8, 0x08, 0xe3, 0xb2, 0xf2, 0xd4, 0x6f, 0x74, 0x88, 0xfa,
                0x25, 0x4b, 0x87
            ]
        );
        assert_eq!(
            keys.auth_signature,
            [
                0x0a, 0x9a, 0xaf, 0x91, 0xec, 0x81, 0x95, 0x7e, 0xf0, 0x22, 0x05, 0xb0, 0x6e,
                0x12, 0x9e, 0xca, 0x27, 0xf6, 0x75, 0xb1, 0x79, 0x8c, 0x03, 0x9c, 0xf3, 0x63,
                0x8f, 0x4f, 0x9f, 0xc7, 0xad, 0x68
            ]
        );
        assert_eq!(
            keys.integrity_signature,
            [
                0xa7, 0x65, 0xa5, 0xe4, 0x99, 0xe0, 0xa7, 0x6b, 0x27, 0x0f, 0xa5, 0x77, 0x10,
                0x14, 0xc4, 0xbf, 0x67, 0x38, 0xe9, 0x6a, 0x5d, 0x4e, 0x95, 0xbd, 0x4d, 0xc9,
                0x94, 0x5a, 0xb6, 0x5d, 0xe4, 0x41
            ]
        );
        // The JVM's SPKI prefix matches ours (the fixed 12 bytes, then the raw key).
        assert_eq!(
            encode_x25519_spki(&pub_a),
            [
                0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00, 0x2a,
                0x69, 0x2e, 0x95, 0x07, 0xee, 0x47, 0x27, 0xbf, 0x1d, 0xde, 0x59, 0xe6, 0xdd,
                0xbb, 0x09, 0x91, 0x1f, 0x2a, 0x2a, 0x99, 0x49, 0x9c, 0xa4, 0xb7, 0x89, 0xb7,
                0x7d, 0x7d, 0x87, 0xcf, 0x2d,
            ]
        );
    }

    /// A full exchange: the server (side A) and the client (side B) derive the
    /// same four keys, the same IVs, and the wire signature verifies.
    #[test]
    fn both_sides_derive_the_same_schedule() {
        let common = SessionCommonInfo {
            protocol_version: 778,
            salt: -6074560437946605749,
            authentication_requested: true,
        };
        let server = SessionKeyExchange::server_side(common, "server", KeyPair::from_seed([1; 32]));
        let client = SessionKeyExchange::client_side(common, "Steve", KeyPair::from_seed([2; 32]));
        let server_keys = server
            .create_session_keys(PublicPeerInfo::new(&client.encoded_public(), "Steve").unwrap())
            .unwrap();
        let client_keys = client
            .create_session_keys(PublicPeerInfo::new(&server.encoded_public(), "server").unwrap())
            .unwrap();
        // The schedules agree on every key.
        assert_eq!(
            server_keys.outbound_stream_key(SERVER_SIDE),
            client_keys.inbound_stream_key(CLIENT_SIDE)
        );
        assert_eq!(
            server_keys.inbound_stream_key(SERVER_SIDE),
            client_keys.outbound_stream_key(CLIENT_SIDE)
        );
        assert_eq!(
            server_keys.auth_signature,
            client_keys.auth_signature
        );
        assert_eq!(
            server_keys.integrity_signature,
            client_keys.integrity_signature
        );
        // The client's signature verifies against the server's expectation
        // (constant-time compare on the server side, as vanilla does).
        let signature = client_keys.compute_integrity_digest();
        let expected = server_keys.compute_integrity_digest();
        assert_eq!(signature, expected);
        // Both sides generate the same IV pair.
        assert_eq!(
            server_keys.generate_iv_pair(),
            client_keys.generate_iv_pair()
        );
        // The Mojang session digest is 40 Base32-hex characters (25 bytes).
        assert_eq!(client_keys.compute_keys_authentication_digest().len(), 40);
    }

    /// Keys from different seeds or names do not agree: the signature fails.
    #[test]
    fn a_mismatched_exchange_fails_the_signature() {
        let common = SessionCommonInfo {
            protocol_version: 778,
            salt: 42,
            authentication_requested: false,
        };
        let server = SessionKeyExchange::server_side(common, "server", KeyPair::from_seed([1; 32]));
        // An impostor client that derived its keys against a different salt.
        let impostor = SessionKeyExchange::client_side(
            SessionCommonInfo {
                salt: 43,
                ..common
            },
            "Steve",
            KeyPair::from_seed([9; 32]),
        );
        let server_keys = server
            .create_session_keys(PublicPeerInfo::new(&impostor.encoded_public(), "Steve").unwrap())
            .unwrap();
        let impostor_keys = impostor
            .create_session_keys(PublicPeerInfo::new(&server.encoded_public(), "server").unwrap())
            .unwrap();
        assert_ne!(
            impostor_keys.compute_integrity_digest(),
            server_keys.compute_integrity_digest()
        );
    }

    /// SPKI round trip and refusals.
    #[test]
    fn x25519_spki_round_trips() {
        let pair = KeyPair::from_seed([3; 32]);
        let encoded = pair.encoded();
        assert_eq!(encoded[..12], [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00]);
        assert_eq!(decode_x25519_spki(&encoded).unwrap(), pair.public);
        assert!(decode_x25519_spki(&[0; 43]).is_err());
        let mut wrong_prefix = encoded;
        wrong_prefix[8] = 0x00;
        assert!(decode_x25519_spki(&wrong_prefix).is_err());
        assert!(decode_x25519_spki(&encoded[..40]).is_err());
    }

    /// `base32_hex` matches RFC 4648 base32hex (verified against Python's
    /// `base64.b32hexencode`, padding omitted).
    #[test]
    fn base32_hex_matches_rfc_4648_vectors() {
        assert_eq!(base32_hex(b""), "");
        assert_eq!(base32_hex(b"f"), "CO");
        assert_eq!(base32_hex(b"fo"), "CPNG");
        assert_eq!(base32_hex(b"foo"), "CPNMU");
        assert_eq!(base32_hex(b"foob"), "CPNMUOG");
        assert_eq!(base32_hex(b"fooba"), "CPNMUOJ1");
        assert_eq!(base32_hex(b"foobar"), "CPNMUOJ1E8");
    }
}
