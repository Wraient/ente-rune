use super::*;

#[test]
fn worker_slot_admission_bounds_live_workers_until_drop() {
    let active = AtomicUsize::new(0);
    let s1 = acquire_slot(&active, 2, None).expect("slot 1");
    let s2 = acquire_slot(&active, 2, None).expect("slot 2");
    assert_eq!(
        acquire_slot(&active, 2, None).err(),
        Some(VideoError::Busy),
        "saturation is retryable, not corrupt"
    );
    assert_eq!(active.load(Ordering::Acquire), 2);
    drop(s1);
    let s3 = acquire_slot(&active, 2, None).expect("slot freed on drop");
    assert!(acquire_slot(&active, 2, None).is_err());
    drop((s2, s3));
    assert_eq!(active.load(Ordering::Acquire), 0);
}
