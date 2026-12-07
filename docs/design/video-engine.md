# Video decode engine (`crates/ente-video`, slice 3)

Headless FFmpeg video and audio decode engine over any `Read + Seek + Send` [`MediaSource`](../../crates/ente-video/src/types.rs). Reads random-access streams without writing plaintext to disk, decodes on a dedicated background thread, and pushes 8-bit NV12 video frames and 48 kHz stereo s16 interleaved PCM audio into bounded queues.

## Architecture and layering

- **Tier:** headless crate (`crates/ente-video`). Never depends on `rune*` or `ente-ui` (enforced by `scripts/guardrails.py`).
- **Zero `unsafe` & sandboxing:** uses `ffmpeg-next` 9.1.0's safe `StreamIo::from_read_seek` + `format::input_from_stream_with_interrupt` (`#![forbid(unsafe_code)]` stays intact at the crate root) with `protocol_whitelist = "none"` and `format_whitelist` restricting containers to single-stream formats so manifests (HLS/DASH/ffconcat) cannot open network or local sub-resources.
- **Platform gating:** on Linux (`cfg(target_os = "linux")`), `ente-video` links system FFmpeg (`libavcodec`, `libavformat`, `libavutil`, `libswscale`, `libswresample`) via `ffmpeg-next`. On macOS and Windows, a stub `Backend` returns `VideoError::UnsupportedPlatform` so workspace CI builds stay green until slice 8 packages FFmpeg per OS (`docs/garden/decisions.md`).
- **Licensing:** `ente-rune` is `AGPL-3.0-only`. System FFmpeg dynamically linked on Linux is typically GPLv3 (`--enable-gpl --enable-version3` on Arch) or GPLv2+ (`ffmpeg` on Ubuntu); slice 8's bundled FFmpeg builds must target LGPLv2.1+ or GPLv3 (`--enable-version3` if GPL codecs are included), never GPLv2-only, so linkage stays compatible with `AGPL-3.0-only`.

## Threads and parking

1. **Caller thread (`VideoEngine::open`, `Opened` / `VideoControl`):**
   - `open` admits at most `MAX_LIVE_WORKERS = 16` decode workers (a thread-spawn failure also returns `Busy`). A slot is held until the worker closure returns, even after a detached `stop()`; the decode thread's own thread-local destructors run after that and are not counted, so the cap bounds running decode work, not OS-thread teardown. `open` spawns `"ente-video-decode"` and blocks only until the initial open/probe completes (`MediaInfo` or typed `VideoError`). Because the probe reads the source, `open` must never run on the UI thread; slice 4 calls it from a background task. The same background task owns teardown: `stop()` and dropping `Opened` can wait up to `STOP_WAIT` (500 ms) for a stalled worker, so the UI only requests teardown and never runs it on its own thread.
   - Post-open `play()`, `pause()`, and `stop()` mutate a small bounded mailbox (`64` entries) and notify the worker `Condvar`. A flood drops the oldest command; the newest is kept, and `pause_flag` is stored under the same lock just before it, so the flag always matches the tail command. `Stop` is never dropped: once the stop flag is set, `play()`/`pause()` push nothing. Callers never run FFmpeg or block on decode backpressure.
   - `pause()` sets `pause_flag` and wakes any full-queue producer push so the worker transitions to `Paused` promptly without dropping in-flight decoded frames.
   - `stop()` sets `stop_flag` (polled by `StreamIo` interrupt callback), closes both queues, waits up to `STOP_WAIT` (500 ms) for the worker closure to exit (after dropping the FFmpeg backend and `MediaSource`), and never joins the detached thread (the decode thread's thread-local destructors run after the exit flag and could block a join), without hanging on a blocked `MediaSource::read` or `MediaSource::drop`.
   - Dropping `Opened.audio` closes only the audio queue so video-only consumers continue uninterrupted past the audio queue cap.
2. **Decode worker thread:**
   - Owns the FFmpeg format context, video/audio decoders, `swscale` context, and `swresample` context exclusively.
   - Parks on `Condvar::wait` in `Paused`, `Ended`, and `Failed(_)` — zero CPU, zero polling, zero wakeups until a command arrives.

## Bounded queues and backpressure

| Queue | Entry cap | Byte cap | Oversized item rule | Backpressure |
|---|---|---|---|---|
| Video (`VideoFrame`, tightly packed NV12) | `MAX_VIDEO_FRAMES = 6` | `MAX_VIDEO_BYTES = 32 MiB` | A frame above the byte budget is admitted only into an empty queue and holds it alone, so 8K UHD (49.8 MB) and DCI 8K (53 MB) play; dimensions whose NV12 frame exceeds `MAX_FRAME_BYTES = 64 MiB` are rejected with `VideoError::Corrupt` before `swscale` allocation | Blocks worker thread on `Condvar`; never drops frames or blocks caller |
| Audio (`AudioChunk`, 48 kHz stereo `i16`) | `MAX_AUDIO_CHUNKS = 128` | `MAX_AUDIO_BYTES = 2 MiB` (~10.9 s) | Chunks exceeding `MAX_AUDIO_BYTES` are rejected before `swresample` output allocation | Blocks worker thread on `Condvar` |

At 1080p NV12 (~3.0 MiB/frame), the video queue holds all 6 frames (~18 MiB); at 4K NV12 (~11.9 MiB/frame), the 32 MiB byte cap limits depth to 2 frames (~24 MiB); at 8K, one frame (~50 MB). Frames above 64 MiB (more than ~44.7 Mpx) are a recorded parity gap: rarer than 8K, and each would be one allocation larger than the whole video budget.

## Format conversion and metadata

- **Rotation:** parsed from the video stream's `DisplayMatrix` side data as `atan2` of the matrix's normalized first column (the `av_display_rotation_get` terms, without its final negation, so the result is already the clockwise rotation that displays the frame upright), rounded and wrapped into `[0, 360)` degrees (with fallback to stream `"rotate"` metadata).
- **Video pixels:** `swscale` (`Flags::BILINEAR`) converts any decoded pixel format to 8-bit NV12, tightly packed into `[Y, UV]` planes ready for Rune's `NativeSurface::push_bytes`. 10-bit HEVC and HDR sources are converted directly to 8-bit NV12 (HDR tone-mapping and metadata flagging are deferred to follow-up slices).
- **Audio PCM:** `swresample` resamples decoded audio to 48 kHz stereo interleaved signed 16-bit (`i16`) and flushes internal delay samples at EOF. Chunk timestamps follow emitted samples, not each input frame's PTS, because the resampler carries samples across frames; continuous input therefore yields gapless chunk timestamps, and the timeline anchors to the first audio frame's timestamp and re-anchors only when the input clock jumps by more than 50 ms.
- **EOF draining:** at demuxer EOF, the worker transitions to `Draining`, calls `send_eof()` on both decoders, drains every buffered frame (including multi-threaded H.264/HEVC lookahead frames), and flushes `swresample` before entering `Ended`.

## Stalls, panics and admission

- **`MediaSource` contract:** `read`, `seek` and `drop` must not panic and must return promptly. FFmpeg polls the interrupt callback only between AVIO calls (`ffmpeg-next` 9.1.0 `stream_io.rs` checks it before each `read`), so it cannot preempt a call in progress and no deadline can be enforced from here; a source that can block (network, a spool waiting on a download) must bound its own calls, as slice 5's encrypted spool reader will.
- **What a stall costs:** a worker stuck in `read` or `drop` keeps its admission slot until the call returns. `stop()` still returns after `STOP_WAIT`, and the detached worker exits as soon as the call returns, freeing its slot (pinned by `tests/admission.rs`: 16 stalls make `open` return `Busy`, and releasing them clears it). Sixteen calls that never return leave every `open` returning `Busy` for the life of the process; recovery is the source's own timeout.
- **Panics:** a panic in `MediaSource::read` or `seek` is caught in `NonEofSource` (unwinding out of FFmpeg's AVIO callback, an `extern "C"` function, would abort the process) and surfaces as `Failed(Io)` or an `Io` open error. A panic in the worker's own per-step Rust code (open, packet decode, conversion, queue push) is caught and becomes `Failed(Corrupt)`, so the state never strands in `Opening` or `Decoding`. A panic in `MediaSource::drop` is outside the contract and is not caught: on the worker it unwinds that thread (its slot still frees and both queues still finish), and on the `Busy` path it unwinds `open`.
- **Untimed frames:** frames without a timestamp advance by one frame interval, `1 / fps`, or 40 ms (25 fps) when the stream reports no usable rate (`frame_interval`).

## Errors and tests

- **Truncated sources fail, never end:** `ffmpeg-next`'s `StreamIo` maps `ErrorKind::UnexpectedEof` to `AVERROR_EOF`, which would turn a truncated or undecryptable stream into a clean `Ended`. `ffmpeg.rs` wraps the source (`NonEofSource`) and re-kinds every source error except `Interrupted` to `EIO`, so a truncated stream and a raw errno such as `EACCES` (which `StreamIo` would pass through as if FFmpeg raised it) both surface as `Failed(VideoError::Io)` (pinned by `tests/playback.rs` and `tests/lifecycle.rs`). Electron shows an error indicator for a slide whose load failed (`web/packages/gallery/components/viewer/photoswipe-core.ts:1336-1349`, rev `82415ed`); slice 4 maps `Failed` to that indicator.
- **Saturation is retryable:** with all 16 decode slots held, `open` returns `VideoError::Busy`, not `Corrupt`.
- **Watchdogs:** every integration test (`tests/playback.rs`, `tests/lifecycle.rs`) runs under a 120 s whole-test watchdog, each drain under 20 s, and each `ffmpeg` fixture run under 60 s (killed and reaped on expiry), so a hang fails fast instead of holding the 90-minute CI job.

## Explicit state machine (`crates/ente-video/src/machine.rs`)

```text
Opening ──OpenSucceeded──► Paused ◄──Pause──┐
   │                          │              │
   │OpenFailed / Stop    Play │              │
   ▼                          ▼              │
Failed / Stopped          Decoding ──────────┘
                              │
                   PacketStep(Eof)
                              ▼
                          Draining ──DrainFinished(Done)──► Ended
```

`step(&mut DecoderState, DecoderEvent) -> Vec<DecoderEffect>` is exhaustive over all 7 states (`Opening`, `Paused`, `Decoding`, `Draining`, `Ended`, `Failed`, `Stopped`) × 7 events with `#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]` and zero wildcard arms.

Total transition table (`—` = explicitly ignored: no state change, no effects). The diagram above is an overview.

| State \ Event | `OpenSucceeded` | `OpenFailed(e)` | `Play` | `Pause` | `PacketStep(o)` | `DrainFinished(o)` | `Stop` |
|---|---|---|---|---|---|---|---|
| `Opening` | `Paused`; `NotifyOpenOk`, `Park` | `Failed(e)`; `NotifyOpenErr(e)`, `Shutdown` | — | — | — | — | `Stopped`; `NotifyOpenErr(Stopped)`, `Shutdown` |
| `Paused` | — | — | `Decoding`; `DecodeNextPacket` | — | — | — | `Stopped`; `Shutdown` |
| `Decoding` | — | — | — | `Paused`; `Park` | `Continue`: `DecodeNextPacket`. `Eof`: `Draining`; `DrainDecoders`. `Interrupted`: —. `Failed(e)`: `Failed(e)`; `NotifyFailed`, `Park` | — | `Stopped`; `Shutdown` |
| `Draining` | — | — | — | `Paused`; `Park` (a later `Play` re-enters `Decoding`, the demuxer reports EOF again, and draining resumes on the already-flushed decoders) | — | `Done`: `Ended`; `NotifyEnded`, `Park`. `Interrupted`: —. `Failed(e)`: `Failed(e)`; `NotifyFailed`, `Park` | `Stopped`; `Shutdown` |
| `Ended` | — | — | — | — | — | — | `Stopped`; `Shutdown` |
| `Failed(_)` | — | — | — | — | — | — | `Stopped`; `Shutdown` |
| `Stopped` | — | — | — | — | — | — | — |

Events come only from the worker thread that owns the state (commands through its mailbox, step outcomes from its own synchronous decode call), so no answer can outlive the attempt it belongs to and no attempt token is needed. Seek (slice 3b) introduces asynchronous answers and adds a `SeekAttempt` token.

## Follow-up slices

- **Slice 3b (Accurate seek):** random-access keyframe seek (`avformat_seek_file`), stale `SeekAttempt` dropping, and seek-epoch queue fencing (preserved on `wip/video-decode-full`).

- **Slice 4 (Player & A/V sync):** playback clock paced by `rune::AudioOutput::position()`, frame upload to `NativeSurface::push_bytes`, viewer controls (`Space`, `M`, Up/Down volume, Left/Right seek), and UI wiring.
- **Slice 5 (Encrypted source wiring):** connect `ente-media`'s random-access secretstream spool reader (`Read + Seek`) as `MediaSource`.
- **Slice 8 (Per-OS FFmpeg packaging):** bundle LGPL/GPLv3-compatible FFmpeg shared libraries and enable the FFmpeg backend on macOS and Windows, replacing the non-Linux `Backend` stub.
- **Slice 9 (HDR tone-mapping):** detect HDR / 10-bit transfers and tone-map (BT.2020 -> BT.709) instead of 8-bit `swscale` truncation.
