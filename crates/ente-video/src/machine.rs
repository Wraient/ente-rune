//! Explicit state machine for the video decode thread (total `step`, zero wildcards).

use crate::types::VideoError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecoderState {
    Opening,
    Paused,
    Decoding,
    Draining,
    Ended,
    Failed(VideoError),
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Continue,
    Eof,
    Interrupted,
    Failed(VideoError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    Done,
    Interrupted,
    Failed(VideoError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecoderEvent {
    OpenSucceeded,
    OpenFailed(VideoError),
    Play,
    Pause,
    PacketStep(StepOutcome),
    DrainFinished(DrainOutcome),
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecoderEffect {
    NotifyOpenOk,
    NotifyOpenErr(VideoError),
    DecodeNextPacket,
    DrainDecoders,
    Park,
    NotifyEnded,
    NotifyFailed(VideoError),
    Shutdown,
}

fn fail(s: &mut DecoderState, err: VideoError) -> Vec<DecoderEffect> {
    *s = DecoderState::Failed(err.clone());
    vec![DecoderEffect::NotifyFailed(err), DecoderEffect::Park]
}

fn stop(s: &mut DecoderState) -> Vec<DecoderEffect> {
    *s = DecoderState::Stopped;
    vec![DecoderEffect::Shutdown]
}

/// Pure, exhaustive transition function over `DecoderState x DecoderEvent`.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut DecoderState, event: DecoderEvent) -> Vec<DecoderEffect> {
    use DecoderEffect as Fx;
    use DecoderEvent as Ev;
    use DecoderState as St;
    match state {
        St::Opening => match event {
            Ev::OpenSucceeded => {
                *state = St::Paused;
                vec![Fx::NotifyOpenOk, Fx::Park]
            }
            Ev::OpenFailed(e) => {
                *state = St::Failed(e.clone());
                vec![Fx::NotifyOpenErr(e), Fx::Shutdown]
            }
            Ev::Stop => {
                *state = St::Stopped;
                vec![Fx::NotifyOpenErr(VideoError::Stopped), Fx::Shutdown]
            }
            Ev::Play | Ev::Pause | Ev::PacketStep(_) | Ev::DrainFinished(_) => vec![],
        },
        St::Paused => match event {
            Ev::Play => {
                *state = St::Decoding;
                vec![Fx::DecodeNextPacket]
            }
            Ev::Stop => stop(state),
            Ev::OpenSucceeded | Ev::OpenFailed(_) | Ev::Pause | Ev::PacketStep(_) | Ev::DrainFinished(_) => vec![],
        },
        St::Decoding => match event {
            Ev::Pause => {
                *state = St::Paused;
                vec![Fx::Park]
            }
            Ev::PacketStep(StepOutcome::Continue) => vec![Fx::DecodeNextPacket],
            Ev::PacketStep(StepOutcome::Eof) => {
                *state = St::Draining;
                vec![Fx::DrainDecoders]
            }
            Ev::PacketStep(StepOutcome::Interrupted) => vec![],
            Ev::PacketStep(StepOutcome::Failed(e)) => fail(state, e),
            Ev::Stop => stop(state),
            Ev::OpenSucceeded | Ev::OpenFailed(_) | Ev::Play | Ev::DrainFinished(_) => vec![],
        },
        St::Draining => match event {
            Ev::Pause => {
                *state = St::Paused;
                vec![Fx::Park]
            }
            Ev::DrainFinished(DrainOutcome::Done) => {
                *state = St::Ended;
                vec![Fx::NotifyEnded, Fx::Park]
            }
            Ev::DrainFinished(DrainOutcome::Interrupted) => vec![],
            Ev::DrainFinished(DrainOutcome::Failed(e)) => fail(state, e),
            Ev::Stop => stop(state),
            Ev::OpenSucceeded | Ev::OpenFailed(_) | Ev::Play | Ev::PacketStep(_) => vec![],
        },
        St::Ended | St::Failed(_) => match event {
            Ev::Stop => stop(state),
            Ev::OpenSucceeded | Ev::OpenFailed(_) | Ev::Play | Ev::Pause | Ev::PacketStep(_) | Ev::DrainFinished(_) => {
                vec![]
            }
        },
        St::Stopped => match event {
            Ev::OpenSucceeded
            | Ev::OpenFailed(_)
            | Ev::Play
            | Ev::Pause
            | Ev::PacketStep(_)
            | Ev::DrainFinished(_)
            | Ev::Stop => vec![],
        },
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
