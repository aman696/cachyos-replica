// Speaking instead of typing: records the microphone, makes a WAV of it and gives that to kestrel, which writes the words
// down. The sound is only in memory, and the microphone is let go in every case.
//
//   const v = new Voice({ send(wav, signal), show(v), put(text), fail(message) });
//   v.start(); v.end(); v.cancel();       v.state: 'off' | 'asking' | 'on' | 'writing', v.secs, v.level (0 to 1, null: not known)
(() => {
  'use strict';

  const RATE = 16000, LONGEST = 120;  // what whisper takes, and seconds
  const TICK = 100;                   // ms between two looks at the time and the level
  const AWAY = 20000;                 // nobody has seen the page for so long: the microphone must not stay open
  const SILENT = 0.003;               // never louder than this: no microphone sound at all, and whisper makes up words for that
  const SPEECH = 0.025;               // RMS above this counts as speech for auto-stop on silence
  const QUIET_END = 1400;             // ms of quiet after speech before ending automatically
  const WAIT_SPEECH = 8000;           // ms to wait for speech before giving up

  const WHY = {
    NotAllowedError: 'The browser did not allow the microphone. Click the sign at the left of the address, allow it for this page and try again.',
    NotFoundError: 'No microphone was found. Plug one in or switch it on, then try again.',
    NotReadableError: 'The microphone does not answer. Another program may be using it.',
    NoWay: 'This browser gives the page no microphone.',
  };
  const SHORT = 'That was too short. Speak first, then press Enter.';
  const NOTHING = 'Nothing was heard. Check that the right microphone is chosen and not muted.';

  /** Channels at 16 kHz as one of 16-bit numbers, behind a header of 44 bytes. */
  function toWav(channels) {
    const n = Math.min(channels[0].length, LONGEST * RATE), out = new DataView(new ArrayBuffer(44 + 2 * n));
    const word = (at, s) => [...s].forEach((c, i) => out.setUint8(at + i, c.charCodeAt(0)));
    word(0, 'RIFF');
    out.setUint32(4, 36 + 2 * n, true);
    word(8, 'WAVEfmt ');
    out.setUint32(16, 16, true);
    out.setUint16(20, 1, true);         // plain numbers
    out.setUint16(22, 1, true);         // one channel
    out.setUint32(24, RATE, true);
    out.setUint32(28, 2 * RATE, true);
    out.setUint16(32, 2, true);
    out.setUint16(34, 16, true);
    word(36, 'data');
    out.setUint32(40, 2 * n, true);
    for (let i = 0; i < n; i++) {
      let sum = 0;
      for (const c of channels) sum += c[i];
      out.setInt16(44 + 2 * i, Math.round(Math.max(-1, Math.min(1, sum / channels.length)) * 32767), true);
    }
    return out.buffer;
  }

  /** `text` with the spaces that it needs between `before` and `after`. */
  function between(before, after, text) {
    text = text.replace(/\s+/g, ' ').trim();
    const joins = /(^|[\s([{]|(^|\s)["'])$/.test(before);      // a quote with a space before it opens
    return (joins ? '' : ' ') + text + (/^[^\s.,;:!?)\]}"']/.test(after) ? ' ' : '');
  }

  const said = text => Object.assign(new Error(text), { ours: true });

  class Voice {
    constructor(page) {
      this.page = page;
      this.run = null;                  // the recording that counts; one that was thrown away finds another here, or none
      this.set('off');
      addEventListener('pagehide', () => this.cancel());
    }

    set(state) {
      this.state = state;
      if (state === 'asking') [this.secs, this.level] = [0, null];
      this.page.show(this);
    }

    async start() {
      if (this.run) return;
      const run = this.run = { parts: [], leave: new AbortController() };
      this.set('asking');
      try {
        if (!navigator.mediaDevices?.getUserMedia || !window.MediaRecorder) throw Object.assign(new Error(), { name: 'NoWay' });
        run.stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
        if (this.run !== run) return this.release(run);          // cancelled while the browser asked
        run.recorder = new MediaRecorder(run.stream);
        run.recorder.ondataavailable = e => run.parts.push(e.data);
        run.recorder.onstop = () => this.write(run);             // also when the microphone is unplugged
        run.recorder.onerror = () => this.lose(run, said('The recording broke off. Try again.'));
        run.recorder.start();
        run.began = Date.now();
        this.hear(run);
        run.timer = setInterval(() => this.tick(run), TICK);
        this.set('on');
      } catch (e) { this.lose(run, e); }
    }

    /** For the level only: the recording works without it, as on a laptop without any sound output. */
    hear(run) {
      try {
        run.sound = new AudioContext();
        run.ear = run.sound.createAnalyser();
        run.sound.createMediaStreamSource(run.stream).connect(run.ear);
        run.wave = new Float32Array(run.ear.fftSize);
      } catch { run.ear = null; }
    }

    tick(run) {
      const now = Date.now();
      this.secs = (now - run.began) / 1000;
      run.away = document.hidden ? run.away || now : 0;
      if (this.secs >= LONGEST || (run.away && now - run.away >= AWAY)) return this.end();
      this.level = null;
      if (run.ear && run.sound.state === 'running') {
        run.ear.getFloatTimeDomainData(run.wave);
        const loud = Math.sqrt(run.wave.reduce((sum, v) => sum + v * v, 0) / run.wave.length);
        this.level = Math.max(0, Math.min(1, 1 + Math.log10(loud || 1e-9) / 2.5));     // from -50 dB to 0 dB
        if (loud > SPEECH) {
          run.speechTicks = (run.speechTicks || 0) + 1;
          if (run.speechTicks >= 2) run.spoke = true;
          run.quietAt = 0;
        } else if (run.spoke) {
          run.quietAt = run.quietAt || now;
          if (now - run.quietAt >= QUIET_END) return this.end();
        } else if (now - run.began >= WAIT_SPEECH) {
          return this.lose(run, said(NOTHING));
        }
      }
      this.page.show(this);
    }

    end() {
      if (this.state !== 'on') return;
      const run = this.run;
      this.secs = (Date.now() - run.began) / 1000;
      this.set('writing');
      if (run.recorder.state !== 'inactive') run.recorder.stop();
      this.release(run);
    }

    cancel() {
      const run = this.run;
      if (!run) return;
      this.run = null;
      run.leave.abort();
      this.release(run);
      this.set('off');
    }

    release(run) {
      clearInterval(run.timer);
      for (const t of run.stream?.getTracks() || []) t.stop();
      run.sound?.close().catch(() => {});
      run.sound = run.ear = null;
    }

    async write(run) {
      if (this.run !== run) return;
      this.end();                       // when it stopped by itself
      try {
        if (this.secs < 0.4) throw said(SHORT);
        const all = await new Blob(run.parts).arrayBuffer();
        // decodeAudioData also brings the sound to the rate of its context
        const sound = await new OfflineAudioContext(1, 1, RATE).decodeAudioData(all).catch(() => { throw said('The browser could not read its own recording. Try again.'); });
        const channels = Array.from({ length: sound.numberOfChannels }, (_, i) => sound.getChannelData(i));
        if (!channels.some(c => c.some(v => Math.abs(v) > SILENT))) throw said(NOTHING);
        if (this.run !== run) return;
        const { text } = await this.page.send(toWav(channels), run.leave.signal).catch(e => { throw Object.assign(e, { ours: true }); });
        if (this.run !== run) return;
        this.run = null;
        this.set('off');
        this.page.put(text);
      } catch (e) { this.lose(run, e); }
    }

    lose(run, e) {
      if (this.run !== run) return this.release(run);
      this.cancel();
      this.page.fail({
        413: 'That was too long. Speak for at most 2 minutes at a time.',
        415: 'kestrel could not read the recording. Try again.',
        422: 'No words were understood. Speak a little louder or closer to the microphone, and try again.',
      }[e.status] || (e.ours ? e.message : WHY[e.name] || `The recording did not work: ${e.message || e.name}`));
    }
  }

  window.Voice = Object.assign(Voice, { toWav, between });
})();
