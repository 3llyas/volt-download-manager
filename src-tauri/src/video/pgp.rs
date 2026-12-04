//! Just enough OpenPGP to check a detached RSA signature (RFC 4880 v4 signature over binary
//! data) against a pinned public key (port of src/main/video/pgp.js). Used to check yt-dlp's
//! SHA2-256SUMS before trusting the hashes in it.

use base64::Engine as _;
use rsa::{BigUint, Pkcs1v15Sign, RsaPublicKey};
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};

/// yt-dlp's release-signing key (https://github.com/yt-dlp/yt-dlp/blob/master/public.key),
/// fingerprint AC0C BBE6 848D 6A87 3464 AF4E 57CF 6593 3B5A 7581.
pub const YTDLP_KEY: &str = "
mQINBGP78C4BEAD0rF9zjGPAt0thlt5C1ebzccAVX7Nb1v+eqQjk+WEZdTETVCg3
WAM5ngArlHdm/fZqzUgO+pAYrB60GKeg7ffUDf+S0XFKEZdeRLYeAaqqKhSibVal
DjvOBOztu3W607HLETQAqA7wTPuIt2WqmpL60NIcyr27LxqmgdN3mNvZ2iLO+bP0
nKR/C+PgE9H4ytywDa12zMx6PmZCnVOOOu6XZEFmdUxxdQ9fFDqd9LcBKY2LDOcS
Yo1saY0YWiZWHtzVoZu1kOzjnS5Fjq/yBHJLImDH7pNxHm7s/PnaurpmQFtDFruk
t+2lhDnpKUmGr/I/3IHqH/X+9nPoS4uiqQ5HpblB8BK+4WfpaiEg75LnvuOPfZIP
KYyXa/0A7QojMwgOrD88ozT+VCkKkkJ+ijXZ7gHNjmcBaUdKK7fDIEOYI63Lyc6Q
WkGQTigFffSUXWHDCO9aXNhP3ejqFWgGMtCUsrbkcJkWuWY7q5ARy/05HbSM3K4D
U9eqtnxmiV1WQ8nXuI9JgJQRvh5PTkny5LtxqzcmqvWO9TjHBbrs14BPEO9fcXxK
L/CFBbzXDSvvAgArdqqlMoncQ/yicTlfL6qzJ8EKFiqW14QMTdAn6SuuZTodXCTi
InwoT7WjjuFPKKdvfH1GP4bnqdzTnzLxCSDIEtfyfPsIX+9GI7Jkk/zZjQARAQAB
tDdTaW1vbiBTYXdpY2tpICh5dC1kbHAgc2lnbmluZyBrZXkpIDxjb250YWN0QGdy
dWI0ay54eXo+iQJOBBMBCgA4FiEErAy75oSNaoc0ZK9OV89lkztadYEFAmP78C4C
GwMFCwkIBwIGFQoJCAsCBBYCAwECHgECF4AACgkQV89lkztadYEVqQ//cW7TxhXg
7Xbh2EZQzXml0egn6j8QaV9KzGragMiShrlvTO2zXfLXqyizrFP4AspgjSn/4NrI
8mluom+Yi+qr7DXT4BjQqIM9y3AjwZPdywe912Lxcw52NNoPZCm24I9T7ySc8lmR
FQvZC0w4H/VTNj/2lgJ1dwMflpwvNRiWa5YzcFGlCUeDIPskLx9++AJE+xwU3LYm
jQQsPBqpHHiTBEJzMLl+rfd9Fg4N+QNzpFkTDW3EPerLuvJniSBBwZthqxeAtw4M
UiAXh6JvCc2hJkKCoygRfM281MeolvmsGNyQm+axlB0vyldiPP6BnaRgZlx+l6MU
cPqgHblb7RW5j9lfr6OYL7SceBIHNv0CFrt1OnkGo/tVMwcs8LH3Ae4a7UJlIceL
V54aRxSsZU7w4iX+PB79BWkEsQzwKrUuJVOeL4UDwWajp75OFaUqbS/slDDVXvK5
OIeuth3mA/adjdvgjPxhRQjA3l69rRWIJDrqBSHldmRsnX6cvXTDy8wSXZgy51lP
m4IVLHnCy9m4SaGGoAsfTZS0cC9FgjUIyTyrq9M67wOMpUxnuB0aRZgJE1DsI23E
qdvcSNVlO+39xM/KPWUEh6b83wMn88QeW+DCVGWACQq5N3YdPnAJa50617fGbY6I
gXIoRHXkDqe23PZ/jURYCv0sjVtjPoVC+bg=";

struct Packet<'a> {
    tag: u8,
    body: &'a [u8],
}

fn be(b: &[u8], at: usize, n: usize) -> Option<usize> {
    let s = b.get(at..at + n)?;
    Some(s.iter().fold(0usize, |a, &x| (a << 8) | x as usize))
}

/// Split binary OpenPGP data into packets.
fn packets(buf: &[u8]) -> Option<Vec<Packet<'_>>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        let hdr = buf[i];
        i += 1;
        if hdr & 0x80 == 0 {
            return None;
        }
        let (tag, len);
        if hdr & 0x40 != 0 {
            tag = hdr & 0x3f;
            let o = *buf.get(i)? as usize;
            i += 1;
            len = if o < 192 {
                o
            } else if o < 224 {
                let l = ((o - 192) << 8) + *buf.get(i)? as usize + 192;
                i += 1;
                l
            } else if o == 255 {
                let l = be(buf, i, 4)?;
                i += 4;
                l
            } else {
                return None; // partial-length packets
            };
        } else {
            tag = (hdr >> 2) & 0x0f;
            len = match hdr & 3 {
                0 => {
                    let l = *buf.get(i)? as usize;
                    i += 1;
                    l
                }
                1 => {
                    let l = be(buf, i, 2)?;
                    i += 2;
                    l
                }
                2 => {
                    let l = be(buf, i, 4)?;
                    i += 4;
                    l
                }
                _ => buf.len() - i,
            };
        }
        out.push(Packet { tag, body: buf.get(i..i + len)? });
        i += len;
    }
    Some(out)
}

/// An OpenPGP MPI at `at`: its bytes and the offset after it.
fn mpi(b: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let bits = be(b, at, 2)?;
    let n = bits.div_ceil(8);
    Some((b.get(at + 2..at + 2 + n)?, at + 2 + n))
}

/// The RSA keys (primary and subkeys) of a base64 transferable public key.
fn rsa_keys(key_base64: &str) -> Vec<RsaPublicKey> {
    let clean: String = key_base64.chars().filter(|c| !c.is_whitespace()).collect();
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(clean) else { return Vec::new() };
    let Some(list) = packets(&raw) else { return Vec::new() };
    list.iter()
        .filter(|p| p.tag == 6 || p.tag == 14)
        .filter(|p| p.body.first() == Some(&4) && matches!(p.body.get(5), Some(1..=3))) // v4 RSA
        .filter_map(|p| {
            let (n, at) = mpi(p.body, 6)?;
            let (e, _) = mpi(p.body, at)?;
            RsaPublicKey::new(BigUint::from_bytes_be(n), BigUint::from_bytes_be(e)).ok()
        })
        .collect()
}

/// True when `sig` (a binary detached signature) is a valid RSA signature of `data` by one of
/// the keys in `key_base64` (yt-dlp's when `None`).
pub fn verify_detached(data: &[u8], sig: &[u8], key_base64: Option<&str>) -> bool {
    check(data, sig, key_base64.unwrap_or(YTDLP_KEY)).unwrap_or(false)
}

fn check(data: &[u8], sig: &[u8], key_base64: &str) -> Option<bool> {
    let s = packets(sig)?.into_iter().find(|p| p.tag == 2)?.body;
    // v4, signature of a binary document, RSA
    if *s.first()? != 4 || *s.get(1)? != 0 || !matches!(s.get(2)?, 1 | 3) {
        return Some(false);
    }
    let algo = *s.get(3)?;
    let hashed_end = 6 + be(s, 4, 2)?;
    let unhashed_len = be(s, hashed_end, 2)?;
    let (value, _) = mpi(s, hashed_end + 2 + unhashed_len + 2)?; // skip the 2-byte hash prefix
    let mut trailer = vec![0x04, 0xff];
    trailer.extend_from_slice(&(hashed_end as u32).to_be_bytes());
    let signed = [data, s.get(..hashed_end)?, &trailer].concat();
    let (digest, scheme): (Vec<u8>, Pkcs1v15Sign) = match algo {
        8 => (Sha256::digest(&signed).to_vec(), Pkcs1v15Sign::new::<Sha256>()),
        9 => (Sha384::digest(&signed).to_vec(), Pkcs1v15Sign::new::<Sha384>()),
        10 => (Sha512::digest(&signed).to_vec(), Pkcs1v15Sign::new::<Sha512>()),
        11 => (Sha224::digest(&signed).to_vec(), Pkcs1v15Sign::new::<Sha224>()),
        _ => return Some(false), // SHA-1 and older are not accepted
    };
    Some(rsa_keys(key_base64).iter().any(|key| {
        use rsa::traits::PublicKeyParts;
        // RSA signatures are left-padded to the modulus length
        let size = key.size();
        let mut padded = vec![0u8; size.saturating_sub(value.len())];
        padded.extend_from_slice(value);
        key.verify(scheme.clone(), &digest, &padded).is_ok()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_key_parses() {
        assert_eq!(rsa_keys(YTDLP_KEY).len(), 1);
    }
}
