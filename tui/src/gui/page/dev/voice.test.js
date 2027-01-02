// Tests of voice.js without a browser or a microphone: node --test --test-force-exit tui/src/gui/page/dev/voice.test.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const source = fs.readFileSync(path.join(__dirname, '../voice.js'), 'utf8');

const soon = () => new Promise(r => setTimeout(r, 5));

// A browser with a pretend microphone. `refuse`: the error of getUserMedia. `sound`: what the recording decodes to.
function page({ refuse, sound = [Float32Array.from({ length: 16000 }, (_, i) => Math.sin(i / 10) / 2)], answer = async () => ({ text: 'hello' }), recorder = true } = {}) {
  const p = { tracks: [], sent: [], put: [], failed: [], states: [], contexts: [], now: 1000, asked: null, ticks: new Map(), away: [] };
  const later = () => { let done; const wait = new Promise(r => { done = r; }); return { wait, done }; };
  p.document = { hidden: false };
  p.permission = later();
  const window = p.window = {
    document: p.document, DOMException, Blob, Float32Array, AbortController,
    Date: { now: () => p.now },
    setInterval: f => { p.ticks.set(f, f); return f; }, clearInterval: f => p.ticks.delete(f),
    addEventListener: (what, f) => { if (what === 'pagehide') p.away.push(f); },
    navigator: { mediaDevices: { getUserMedia: async what => {
      p.asked = what;
      await p.permission.wait;
      if (refuse) throw new DOMException('', refuse);
      const track = { live: true, stop() { this.live = false; } };
      p.tracks.push(track);
      return { getTracks: () => [track] };
    } } },
    MediaRecorder: recorder && class {
      constructor() { p.recorder = this; this.state = 'inactive'; if (recorder === 'broken') throw new DOMException('no codec', 'NotSupportedError'); }
      start() { this.state = 'recording'; }
      stop() { this.state = 'inactive'; setTimeout(() => { this.ondataavailable({ data: new Blob(['x']) }); this.onstop(); }); }
    },
    AudioContext: class {
      constructor() { p.contexts.push(this); this.open = true; this.state = p.silent ? 'suspended' : 'running'; }
      createAnalyser() { return { fftSize: 8, getFloatTimeDomainData: a => a.fill(p.loud ?? 0.1) }; }
      createMediaStreamSource() { return { connect() {} }; }
      async close() { this.open = false; }
    },
    OfflineAudioContext: class {
      constructor(channels, length, rate) { p.rate = rate; }
      async decodeAudioData() { if (!sound) throw new DOMException('', 'EncodingError'); return { numberOfChannels: sound.length, getChannelData: i => sound[i] }; }
    },
  };
  window.window = window;
  vm.runInNewContext(source, window);
  p.voice = new window.Voice({
    send: (wav, signal) => { p.sent.push({ wav, signal }); return answer(p); },
    show: v => { if (p.states.at(-1) !== v.state) p.states.push(v.state); },
    put: text => p.put.push(text), fail: text => p.failed.push(text),
  });
  p.allow = async () => { p.permission.done(); await soon(); };
  p.tick = secs => { p.now += secs * 1000; for (const f of [...p.ticks.values()]) f(); };
  p.speak = async (secs = 1) => { p.voice.start(); await p.allow(); p.tick(secs); };
  p.clean = () => {
    assert.ok(p.tracks.every(t => !t.live), 'a microphone is still open');
    assert.ok(p.contexts.every(c => !c.open), 'the level still listens');
    assert.equal(p.ticks.size, 0);
  };
  return p;
}
const { Voice } = page().window;
const same = (a, b) => assert.equal(JSON.stringify(a), JSON.stringify(b));

test('the WAV has a true header and one channel of 16-bit numbers', () => {
  const b = Buffer.from(Voice.toWav([Float32Array.of(0, 1, -1, 2, -2, 0.5), Float32Array.of(0, 1, -1, 2, -2, 0)]));
  assert.equal(b.length, 44 + 12);
  assert.equal(b.toString('latin1', 0, 4) + b.toString('latin1', 8, 16) + b.toString('latin1', 36, 40), 'RIFFWAVEfmt data');
  same([4, 16, 24, 28, 40].map(at => b.readUInt32LE(at)), [b.length - 8, 16, 16000, 32000, 12]);
  same([20, 22, 32, 34].map(at => b.readUInt16LE(at)), [1, 1, 2, 16]);
  same([0, 1, 2, 3, 4, 5].map(i => b.readInt16LE(44 + 2 * i)), [0, 32767, -32767, 32767, -32767, 8192]);   // too loud is cut, two channels become their middle
});

test('no WAV is longer than 120 seconds', () => {
  assert.equal(Voice.toWav([new Float32Array(121 * 16000)]).byteLength, 44 + 120 * 32000);
  assert.equal(Voice.toWav([new Float32Array(0)]).byteLength, 44);
});

test('spaces only where they are needed', () => {
  for (const [before, after, want] of [
    ['', '', 'one two'], ['Look:', '', ' one two'], ['Look: ', '', 'one two'], ['Look\n', 'then', 'one two '], ['a', 'b', ' one two '],
    ['(', ')', 'one two'], ['say "', '"', 'one two'], ['he said "yes"', '', ' one two'], ['a', '. b', ' one two'], ['a', ' b', ' one two'],
  ]) assert.equal(Voice.between(before, after, ' one\n two '), want, JSON.stringify([before, after]));
});

test('from the click to the words', async () => {
  const p = page();
  p.voice.start();
  assert.equal(p.voice.state, 'asking');
  await p.allow();
  assert.equal(p.tracks[0].live, true);
  p.tick(1.5);
  assert.equal(p.voice.secs, 1.5);
  assert.ok(p.voice.level > 0.4 && p.voice.level < 0.8, String(p.voice.level));
  p.voice.end();
  p.clean();                            // at once, not only when the words are there
  await soon();
  same(p.states, ['off', 'asking', 'on', 'writing', 'off']);
  assert.equal(p.rate, 16000);
  assert.equal(p.sent[0].wav.byteLength, 44 + 32000);
  same([p.put, p.failed], [['hello'], []]);
  p.silent = true;                      // and once more, on a laptop that plays no sound
  p.voice.start();
  await soon();
  p.tick(1);
  assert.equal(p.voice.level, null);
  assert.equal(p.voice.state, 'on');
  p.voice.cancel();
  p.clean();
});

test('thrown away: nothing is sent, whenever that happens', async () => {
  const early = page();
  early.voice.start();
  early.voice.cancel();
  await early.allow();                  // the browser gives the microphone only now
  assert.equal(early.tracks.length, 1);
  early.clean();
  const during = page();
  await during.speak();
  during.voice.cancel();
  await soon();
  during.clean();
  let answer;
  const late = page({ answer: () => new Promise(r => { answer = r; }) });
  await late.speak();
  late.voice.end();
  await soon();
  late.voice.cancel();
  assert.equal(late.sent[0].signal.aborted, true);
  answer({ text: 'too late' });
  await soon();
  for (const p of [early, during, late]) same([p.voice.state, p.put, p.failed], ['off', [], []]);
  same([early.sent.length, during.sent.length], [0, 0]);
});

test('ends by itself: after 120 s, unseen for 20 s, when the microphone goes, when the page is left', async () => {
  const long = page();
  await long.speak(119);
  assert.equal(long.voice.state, 'on');
  long.tick(1);
  assert.equal(long.voice.state, 'writing');
  long.clean();
  const hidden = page();
  await hidden.speak();
  hidden.document.hidden = true;
  hidden.tick(1);
  hidden.tick(15);
  hidden.document.hidden = false;       // looked at again in time
  hidden.tick(10);
  hidden.document.hidden = true;
  hidden.tick(1);
  hidden.tick(19);
  assert.equal(hidden.voice.state, 'on');
  hidden.tick(1);
  hidden.clean();
  const pulled = page();
  await pulled.speak();
  pulled.recorder.stop();
  await soon();
  pulled.clean();
  await soon();
  for (const p of [long, hidden, pulled]) same(p.put, ['hello']);
  const left = page();
  await left.speak();
  left.away[0]();
  await soon();
  left.clean();
  same([left.voice.state, left.sent.length], ['off', 0]);
});

test('every error lets the microphone go and says what to do', async () => {
  const no = status => async () => { throw Object.assign(new Error('Set KESTREL_WHISPER_CLI.'), { status }); };
  for (const [how, words] of [
    [{ refuse: 'NotAllowedError' }, /did not allow/], [{ refuse: 'NotFoundError' }, /No microphone/], [{ refuse: 'NotReadableError' }, /Another program/],
    [{ recorder: false }, /gives the page no/], [{ recorder: 'broken' }, /did not work: no codec/], [{ sound: null }, /could not read its own/],
    [{ sound: [new Float32Array(16000)] }, /Nothing was heard/], [{ answer: no(409) }, /^Set KESTREL_WHISPER_CLI\.$/], [{ answer: no(413) }, /at most 2 minutes/],
    [{ answer: no(415) }, /could not read the recording/], [{ answer: no(422) }, /No words/], [{ answer: no() }, /^Set/],
  ]) {
    const p = page(how);
    await p.speak();
    p.voice.end();
    await soon();
    p.clean();
    assert.equal(p.voice.state, 'off');
    assert.equal(p.failed.length, 1, String(words));
    assert.match(p.failed[0], words);
    same(p.put, []);
  }
  const short = page();
  await short.speak(0.2);
  short.voice.end();
  await soon();
  short.clean();
  assert.match(short.failed[0], /too short/);
  assert.equal(short.sent.length, 0);
});

test('auto-stops after silence following speech, tolerates brief pauses, and gives up if silent', async () => {
  const auto = page();
  auto.voice.start();
  await auto.allow();
  auto.loud = 0.1;
  auto.tick(0.2);
  auto.tick(0.2);                       // 2 speech ticks
  auto.loud = 0.005;                    // brief pause (< 1.4 s)
  auto.tick(0.8);
  assert.equal(auto.voice.state, 'on');
  auto.loud = 0.1;                      // resumes speaking
  auto.tick(0.2);
  auto.loud = 0.005;                    // silence after finishing
  auto.tick(0.8);                       // stamps quietAt
  assert.equal(auto.voice.state, 'on');
  auto.tick(1.3);                       // 1.3 s quiet (< 1.4 s)
  assert.equal(auto.voice.state, 'on');
  auto.tick(0.2);                       // 1.5 s quiet (>= 1.4 s)
  assert.equal(auto.voice.state, 'writing');
  auto.clean();
  await soon();
  same([auto.put, auto.failed], [['hello'], []]);

  const quiet = page();
  quiet.loud = 0.005;
  quiet.voice.start();
  await quiet.allow();
  quiet.tick(7.9);
  assert.equal(quiet.voice.state, 'on');
  quiet.tick(0.2);                      // >= 8 s with no speech
  quiet.clean();
  assert.equal(quiet.voice.state, 'off');
  assert.match(quiet.failed[0], /Nothing was heard/);
  assert.equal(quiet.sent.length, 0);

  const fallback = page();
  fallback.silent = true;               // AudioContext unavailable/suspended
  fallback.voice.start();
  await fallback.allow();
  fallback.tick(10);
  assert.equal(fallback.voice.state, 'on');
  fallback.voice.cancel();
  fallback.clean();
});
