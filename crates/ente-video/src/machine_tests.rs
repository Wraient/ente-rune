use super::*;

fn err() -> VideoError {
    VideoError::Corrupt {
        reason: "bad stream".into(),
    }
}

#[test]
fn opening_transitions() {
    let mut s = DecoderState::Opening;
    assert_eq!(step(&mut s, DecoderEvent::Play), Vec::<DecoderEffect>::new());
    assert_eq!(s, DecoderState::Opening);

    assert_eq!(
        step(&mut s, DecoderEvent::OpenSucceeded),
        vec![DecoderEffect::NotifyOpenOk, DecoderEffect::Park]
    );
    assert_eq!(s, DecoderState::Paused);

    let mut s_fail = DecoderState::Opening;
    let e = err();
    assert_eq!(
        step(&mut s_fail, DecoderEvent::OpenFailed(e.clone())),
        vec![DecoderEffect::NotifyOpenErr(e.clone()), DecoderEffect::Shutdown]
    );
    assert_eq!(s_fail, DecoderState::Failed(e));

    let mut s_stop = DecoderState::Opening;
    assert_eq!(
        step(&mut s_stop, DecoderEvent::Stop),
        vec![
            DecoderEffect::NotifyOpenErr(VideoError::Stopped),
            DecoderEffect::Shutdown
        ]
    );
    assert_eq!(s_stop, DecoderState::Stopped);
}

#[test]
fn pause_play_and_decode_to_eof_drain() {
    let mut s = DecoderState::Paused;
    assert_eq!(step(&mut s, DecoderEvent::Play), vec![DecoderEffect::DecodeNextPacket]);
    assert_eq!(s, DecoderState::Decoding);

    assert_eq!(
        step(&mut s, DecoderEvent::PacketStep(StepOutcome::Continue)),
        vec![DecoderEffect::DecodeNextPacket]
    );
    assert_eq!(s, DecoderState::Decoding);

    assert_eq!(step(&mut s, DecoderEvent::Pause), vec![DecoderEffect::Park]);
    assert_eq!(s, DecoderState::Paused);

    assert_eq!(step(&mut s, DecoderEvent::Play), vec![DecoderEffect::DecodeNextPacket]);
    assert_eq!(
        step(&mut s, DecoderEvent::PacketStep(StepOutcome::Eof)),
        vec![DecoderEffect::DrainDecoders]
    );
    assert_eq!(s, DecoderState::Draining);

    // Pausing during drain parks cleanly; resuming finishes draining into Ended.
    assert_eq!(step(&mut s, DecoderEvent::Pause), vec![DecoderEffect::Park]);
    assert_eq!(s, DecoderState::Paused);
    assert_eq!(step(&mut s, DecoderEvent::Play), vec![DecoderEffect::DecodeNextPacket]);
    assert_eq!(
        step(&mut s, DecoderEvent::PacketStep(StepOutcome::Eof)),
        vec![DecoderEffect::DrainDecoders]
    );

    assert_eq!(
        step(&mut s, DecoderEvent::DrainFinished(DrainOutcome::Done)),
        vec![DecoderEffect::NotifyEnded, DecoderEffect::Park]
    );
    assert_eq!(s, DecoderState::Ended);
}

#[test]
fn drive_to_silence_on_terminal_and_failure_states() {
    let mut s = DecoderState::Decoding;
    let failure = err();
    assert_eq!(
        step(&mut s, DecoderEvent::PacketStep(StepOutcome::Failed(failure.clone()))),
        vec![DecoderEffect::NotifyFailed(failure.clone()), DecoderEffect::Park]
    );
    assert_eq!(s, DecoderState::Failed(failure.clone()));

    for i in 0..1_000 {
        let ev = match i % 4 {
            0 => DecoderEvent::Play,
            1 => DecoderEvent::Pause,
            2 => DecoderEvent::PacketStep(StepOutcome::Continue),
            _ => DecoderEvent::DrainFinished(DrainOutcome::Done),
        };
        assert!(step(&mut s, ev).is_empty());
        assert_eq!(s, DecoderState::Failed(failure.clone()));
    }

    assert_eq!(step(&mut s, DecoderEvent::Stop), vec![DecoderEffect::Shutdown]);
    assert_eq!(s, DecoderState::Stopped);

    for _ in 0..1_000 {
        assert!(step(&mut s, DecoderEvent::Play).is_empty());
        assert!(step(&mut s, DecoderEvent::Stop).is_empty());
        assert!(step(&mut s, DecoderEvent::Pause).is_empty());
        assert_eq!(s, DecoderState::Stopped);
    }
}

#[test]
fn exhaustive_state_event_matrix_does_not_panic() {
    let sample_err = err();
    let states = vec![
        DecoderState::Opening,
        DecoderState::Paused,
        DecoderState::Decoding,
        DecoderState::Draining,
        DecoderState::Ended,
        DecoderState::Failed(sample_err.clone()),
        DecoderState::Stopped,
    ];
    let events = vec![
        DecoderEvent::OpenSucceeded,
        DecoderEvent::OpenFailed(sample_err.clone()),
        DecoderEvent::Play,
        DecoderEvent::Pause,
        DecoderEvent::PacketStep(StepOutcome::Continue),
        DecoderEvent::PacketStep(StepOutcome::Eof),
        DecoderEvent::PacketStep(StepOutcome::Interrupted),
        DecoderEvent::PacketStep(StepOutcome::Failed(sample_err.clone())),
        DecoderEvent::DrainFinished(DrainOutcome::Done),
        DecoderEvent::DrainFinished(DrainOutcome::Interrupted),
        DecoderEvent::DrainFinished(DrainOutcome::Failed(sample_err)),
        DecoderEvent::Stop,
    ];

    for init in &states {
        for ev in &events {
            let mut st = init.clone();
            let _ = step(&mut st, ev.clone());
        }
    }
}
