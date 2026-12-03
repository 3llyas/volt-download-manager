'use strict';
const path = require('path');

const CATEGORIES = [
  { id: 'compressed', name: 'Compressed', exts: ['zip', 'rar', '7z', 'tar', 'gz', 'bz2', 'xz', 'zst', 'iso', 'cab', 'arj', 'lzh', 'tgz'] },
  { id: 'documents', name: 'Documents', exts: ['pdf', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'txt', 'rtf', 'odt', 'ods', 'epub', 'csv', 'md'] },
  { id: 'music', name: 'Music', exts: ['mp3', 'wav', 'flac', 'aac', 'ogg', 'm4a', 'wma', 'opus', 'aif'] },
  { id: 'programs', name: 'Programs', exts: ['exe', 'msi', 'msix', 'appx', 'dmg', 'pkg', 'deb', 'rpm', 'apk', 'appimage', 'bat', 'jar'] },
  { id: 'video', name: 'Video', exts: ['mp4', 'mkv', 'avi', 'mov', 'wmv', 'webm', 'flv', 'm4v', 'mpg', 'mpeg', '3gp', 'ts'] },
  { id: 'images', name: 'Images', exts: ['jpg', 'jpeg', 'png', 'gif', 'webp', 'bmp', 'svg', 'tif', 'tiff', 'heic', 'avif', 'psd'] },
];

function categoryFor(filename) {
  const ext = path.extname(filename || '').slice(1).toLowerCase();
  const c = CATEGORIES.find((c) => c.exts.includes(ext));
  return c ? c.id : 'general';
}

// Windows-safe file names (also fine on Linux/macOS).
function sanitizeFilename(name) {
  let n = String(name || '').replace(/[\u0000-\u001f<>:"/\\|?*]+/g, '_').replace(/[. ]+$/, '').trim();
  if (/^(con|prn|aux|nul|com\d|lpt\d)(\..*)?$/i.test(n)) n = '_' + n;
  return n.slice(0, 200) || 'download';
}

function filenameFromContentDisposition(cd) {
  if (!cd) return null;
  const star = /filename\*\s*=\s*([^']*)'[^']*'([^;]+)/i.exec(cd);
  if (star) {
    try { return decodeURIComponent(star[2].trim().replace(/^"|"$/g, '')); } catch { /* fall through */ }
  }
  const plain = /filename\s*=\s*("([^"]*)"|[^;]+)/i.exec(cd);
  if (plain) return (plain[2] ?? plain[1]).trim();
  return null;
}

function filenameFromUrl(u) {
  try {
    const p = new URL(u).pathname;
    const last = decodeURIComponent(p.split('/').filter(Boolean).pop() || '');
    return last || null;
  } catch { return null; }
}

function uid() {
  return Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
}

module.exports = { CATEGORIES, categoryFor, sanitizeFilename, filenameFromContentDisposition, filenameFromUrl, uid };
