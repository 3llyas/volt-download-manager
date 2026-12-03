'use strict';

// Token-bucket rate limiter. bytesPerSec = 0 means unlimited.
class RateLimiter {
  constructor(bytesPerSec = 0) {
    this.setRate(bytesPerSec);
  }
  setRate(bytesPerSec) {
    this.rate = Math.max(0, bytesPerSec | 0);
    this.tokens = this.rate;
    this.last = Date.now();
  }
  // Consume n bytes; returns how many ms the caller should wait before reading more.
  take(n) {
    if (!this.rate) return 0;
    const now = Date.now();
    this.tokens = Math.min(this.rate, this.tokens + ((now - this.last) / 1000) * this.rate);
    this.last = now;
    this.tokens -= n;
    if (this.tokens >= 0) return 0;
    return Math.ceil((-this.tokens / this.rate) * 1000);
  }
}

module.exports = { RateLimiter };
