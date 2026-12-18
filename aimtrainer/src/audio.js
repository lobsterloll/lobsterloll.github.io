class SoundEngine {
  constructor() {
    this.ctx = null;
    this.muted = false;
  }

  ensureContext() {
    if (!this.ctx && typeof AudioContext !== 'undefined') {
      this.ctx = new AudioContext();
    }
    if (this.ctx && this.ctx.state === 'suspended') {
      this.ctx.resume().catch(() => {});
    }
  }

  playTone(freq, duration, type = 'sine', gainVal = 0.08) {
    if (this.muted) return;
    this.ensureContext();
    if (!this.ctx) return;

    const now = this.ctx.currentTime;
    const osc = this.ctx.createOscillator();
    const gain = this.ctx.createGain();
    osc.type = type;
    osc.frequency.setValueAtTime(freq, now);
    gain.gain.setValueAtTime(gainVal, now);
    gain.gain.exponentialRampToValueAtTime(0.0001, now + duration);

    osc.connect(gain);
    gain.connect(this.ctx.destination);
    osc.start(now);
    osc.stop(now + duration);
  }

  hit() {
    this.playTone(880, 0.075, 'triangle', 0.1);
  }

  miss() {
    this.playTone(180, 0.09, 'sine', 0.06);
  }

  stageComplete() {
    this.playTone(587.33, 0.12, 'triangle', 0.08);
    setTimeout(() => this.playTone(880, 0.18, 'triangle', 0.08), 90);
  }
}

export const sound = new SoundEngine();
