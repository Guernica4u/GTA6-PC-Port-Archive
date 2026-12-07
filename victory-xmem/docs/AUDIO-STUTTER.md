# Audio stutter: what it was and what changed

Some players heard steady dropouts in the sound, worst driving with the radio
on, at any frame rate and with an fps cap too. Recorded from the sound card's
monitor, they are runs of digital silence (both channels exactly 0), nearly all
exactly 10 ms long: 17 % of the time in a drive with the radio on, 1.7 % of a
quiet headless minute at the save spot.

Three causes stack up. Two are in Wine, one is here.

## How the game plays sound

The title does not use XAudio2. It renders through the Windows spatial audio
API (`ISpatialAudioObjectRenderStream`, two static objects, float, 48 kHz),
which Wine implements in `mmdevapi` on top of its PulseAudio driver.
Wine wakes the title's render thread every 10 ms; the render thread copies a
block from the title's own mixer, which runs as a job on one of the title's
worker threads. Opus streams (radio, speech) go through `xapu.dll`, reverb
through the audio coprocessor's convolutions (`dsp.rs`).

## 1. Wine's spatial audio: one fixed period per update

`SAORS_BeginUpdatingAudioObjects` always offered exactly one period (480
frames). Wake-ups under Wine jitter by several ms (3.4-14 ms apart, 5th to 95th
percentile, against a 10 ms period). A late wake-up lost its share for good:
the next update still added only one period, the buffer ran dry and played
silence. An early wake-up came before the title's mixer job had finished: the
title then fills the whole update with zeros (measured: the silent updates came
a median 5.6 ms after the one before, the others 10 ms, and 2.5 ms into a mixer
pass rather than ~10 ms after one).

`patches/wine-audio.patch`, `dlls/mmdevapi/spatialaudio.c`:

- each update offers all free space in whole periods, so a late caller refills
  what drained;
- an update whose trailing periods are all digital silence is not committed
  while audio is still queued: the silent part is held back and the title is
  woken again 2 ms later, by when its mix is ready (`WINE_SPATIAL_RETRY=0`
  turns this off). After 25 ms of silence the title is taken to have dropped
  that audio and the silence is committed, so the buffer stays full; when the
  queue runs dry, one period of it at a time. Holding back longer is worse: the
  title goes on from the present after a stall, not from where it stopped, so
  waiting only drains the buffer (a 150 ms limit measured 2.1 % silence live,
  25 ms 0.1 %);
- the stream's buffer is 50 ms instead of Wine's minimum of three periods
  (`WINE_SPATIAL_BUFFER_MS`).

## 2. Wine's PulseAudio driver: three periods on the server

`winepulse` asked the server for `tlength` = 3 periods (~25 ms) and writes on
its own 10 ms timer. With the server refilling in 10 ms steps and the timer up
to 14 ms late (99th percentile), the server ran dry for one quantum (256
frames, 5.3 ms gaps, ~5 a minute) while Wine still held queued audio
(`pulse_write held: 12032, avail: 0` just before `Underflow`). A larger Wine
buffer alone did not help. `dlls/winepulse.drv/pulse.c`: `tlength` is the
client's whole buffer, so the server holds all of it. Streams with a
three-period buffer, as most have, are unchanged. 34 underflows in a headless
run before, 0 after.

## 3. Here: the mixer thread did the coprocessors' work

Timing every `XApuEnqueueCommand` and `XDspSubmitCommand` on the title's
mixing thread: it was 60-75 % busy standing still, of that 15-25 points Opus
decoding (~40 µs a packet, 127 packets a pass at the median, up to 1300) and
~10 points convolution. With traffic and the radio, more. On the console both
run on their own hardware beside the title.

`apu.rs`: Opus commands decode on threads of ours (`VICTORY_APU_THREADS`,
default a quarter of the cores, 2-4; 0 decodes inline as before). A stream's
commands run in the order queued, different streams at once. Dequeuing (and
`XApuGetResultCount`) waits for a result still decoding, so to the title a
result is ready whenever it asks, as before; it gets the decoding done in the
meantime. `dsp.rs`: convolutions complete on a DSP thread
(`VICTORY_DSP_ASYNC=0` for inline), the title seeing them in the status block
as before. The unit tests pass unchanged apart from waiting for the DSP thread.

## Results

Silence recorded from the output (`pw-record` on the sink's monitor, gaps of
>= 2 ms of digital zero; the first 10.7 ms of any recording is the recorder
starting, not a gap):

| | headless, save spot, 1 min | live, driving (USB headset) |
|---|---|---|
| before | 102 gaps, 1.7 % | 17 % (radio on) |
| spatial audio: all free space per update only | | 243 gaps / 30 s, 8.1 % |
| spatial audio: + hold back and retry | 12 gaps, 0.1 % | |
| + Opus/DSP off the mixer | 8 gaps (all 5.3 ms) | |
| + winepulse tlength | 0 gaps (standing and sprinting) | 1 gap / 30 s, 0.1 % |

Frame rate unchanged.

## What is left

The remaining gaps (a 30 ms one every half minute or so, live) come with the
title's own frame hitches (45-80 ms frames): for 30-60 ms it queues no mixer
job at all (its worker sits in `WaitForSingleObject` in its job loop, sampled
by suspending it) and then carries on from the present. No buffer covers that
without adding latency the length of the hitch. What wakes the mixer job is
not yet known; if it is the frame loop, the fix is the frame hitches.

## Using it

The fork's part is in the build. The Wine part is opt-in, for a plain Wine of
an upstream release (for example `PROTON=/path/to/wine-11.22` with that
release's `files/bin/wine`):

    tools/wine-audio.sh        # builds and installs the two files (originals kept as *.orig)
    tools/wine-audio.sh undo   # puts the originals back

It fetches that Wine release, applies `patches/wine-audio.patch`, builds only
`mmdevapi.dll` and `winepulse.so` and puts them in that Wine. Proton's Wine is a
fork: it is left alone. The changes are meant for Wine upstream as well.

## Measuring

    pw-record --target <sink id> -P '{ stream.capture.sink=true }' --rate 48000 --channels 2 --format s16 out.wav

and count runs of >= 96 frames where both channels are 0. `WINEDEBUG=warn+pulse`
shows server underflows.
