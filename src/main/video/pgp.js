'use strict';
/**
 * Just enough OpenPGP to check a detached RSA signature (RFC 4880 v4 signature over binary data)
 * against a pinned public key. Used to check yt-dlp's SHA2-256SUMS before trusting its hashes.
 */
const crypto = require('crypto');

// yt-dlp's release-signing key (https://github.com/yt-dlp/yt-dlp/blob/master/public.key),
// fingerprint AC0C BBE6 848D 6A87 3464 AF4E 57CF 6593 3B5A 7581.
const YTDLP_KEY = `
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
gXIoRHXkDqe23PZ/jURYCv0sjVtjPoVC+bg=`;

const HASHES = { 2: 'sha1', 8: 'sha256', 9: 'sha384', 10: 'sha512', 11: 'sha224' };

/** Split binary OpenPGP data into { tag, body } packets. */
function packets(buf) {
  const out = [];
  let i = 0;
  while (i < buf.length) {
    const hdr = buf[i++];
    if (!(hdr & 0x80)) throw new Error('Not an OpenPGP packet');
    let tag, len;
    if (hdr & 0x40) { // new format
      tag = hdr & 0x3f;
      const o = buf[i++];
      if (o < 192) len = o;
      else if (o < 224) len = ((o - 192) << 8) + buf[i++] + 192;
      else if (o === 255) { len = buf.readUInt32BE(i); i += 4; } else throw new Error('Partial-length packets are not supported');
    } else { // old format
      tag = (hdr >> 2) & 0x0f;
      const lt = hdr & 3;
      if (lt === 0) len = buf[i++];
      else if (lt === 1) { len = buf.readUInt16BE(i); i += 2; } else if (lt === 2) { len = buf.readUInt32BE(i); i += 4; } else len = buf.length - i;
    }
    out.push({ tag, body: buf.subarray(i, i + len) });
    i += len;
  }
  return out;
}

/** Read an OpenPGP MPI at offset; returns [bytes, nextOffset]. */
function mpi(b, at) {
  const bits = b.readUInt16BE(at);
  const n = Math.ceil(bits / 8);
  return [b.subarray(at + 2, at + 2 + n), at + 2 + n];
}
const b64url = (b) => Buffer.from(b).toString('base64url');

/** All RSA keys (primary and subkeys) of a base64 transferable public key. */
function rsaKeys(base64) {
  const keys = [];
  for (const p of packets(Buffer.from(base64.replace(/\s+/g, ''), 'base64'))) {
    if (p.tag !== 6 && p.tag !== 14) continue;
    const b = p.body;
    if (b[0] !== 4 || ![1, 2, 3].includes(b[5])) continue; // v4 RSA only
    const [n, at] = mpi(b, 6);
    const [e] = mpi(b, at);
    keys.push(crypto.createPublicKey({ key: { kty: 'RSA', n: b64url(n), e: b64url(e) }, format: 'jwk' }));
  }
  return keys;
}

/** True when `sig` (binary detached signature) is a valid RSA signature of `data` by one of the key's keys. */
function verifyDetached(data, sig, keyBase64 = YTDLP_KEY) {
  try { return check(data, sig, keyBase64); } catch { return false; } // malformed signature data
}

function check(data, sig, keyBase64) {
  const p = packets(Buffer.isBuffer(sig) ? sig : Buffer.from(sig)).find((x) => x.tag === 2);
  if (!p) return false;
  const s = p.body;
  if (s[0] !== 4 || s[1] !== 0x00 || ![1, 3].includes(s[2])) return false; // v4, binary document, RSA
  const hash = HASHES[s[3]];
  if (!hash) return false;
  const hashedLen = s.readUInt16BE(4);
  const hashedEnd = 6 + hashedLen;
  const unhashedLen = s.readUInt16BE(hashedEnd);
  const [value] = mpi(s, hashedEnd + 2 + unhashedLen + 2); // skip the 2-byte hash prefix
  const trailer = Buffer.alloc(6);
  trailer[0] = 0x04; trailer[1] = 0xff; trailer.writeUInt32BE(hashedEnd, 2);
  const signed = Buffer.concat([Buffer.from(data), s.subarray(0, hashedEnd), trailer]);
  return rsaKeys(keyBase64).some((key) => {
    // RSA signatures are left-padded to the modulus length
    const size = Math.ceil((key.asymmetricKeyDetails?.modulusLength || value.length * 8) / 8);
    const padded = value.length < size ? Buffer.concat([Buffer.alloc(size - value.length), value]) : value;
    try { return crypto.verify(hash, signed, key, padded); } catch { return false; }
  });
}

module.exports = { verifyDetached, YTDLP_KEY };
