use super::*;
fn active() -> Draft {
    let mut d = Draft::new("a", 1, 0);
    d.view.on = true;
    d.view.interval_minutes = 2;
    d
}

#[test]
fn disclosure_and_manual_refresh_share_one_clock() {
    let mut d = active();
    let now = Instant::now();
    assert!(!d.due(now));
    d.disclose(now);
    assert!(!d.due(now + Duration::from_secs(119)));
    assert!(d.due(now + Duration::from_secs(120)));
    d.manual = true;
    assert!(d.due(now));
    d.invalidate();
    assert!(!d.due(now + Duration::from_secs(300)));
}
#[test]
fn failed_input_is_pending_and_stop_rejects_a_held_response() {
    let mut d = active();
    d.view.markdown = "accepted".into();
    let now = Instant::now();
    d.disclose(now);
    d.failed(now, "timeout");
    assert_eq!(d.view.markdown, "accepted");
    assert!(!d.due(now));
    assert!(d.due(now + Duration::from_secs(60)));
    let token = d.cancel.clone();
    let generation = d.view.generation;
    d.freeze();
    assert!(token.is_cancelled());
    assert!(!d.matches(1, generation));
    assert_eq!(d.view.markdown, "accepted");
    assert!(!d.view.recording);
}
#[test]
fn resume_never_reuses_a_previous_recording() {
    let mut d = active();
    d.view.markdown = "old".into();
    d.freeze();
    let next = Draft::new("a", 2, 0);
    assert!(!next.matches(1, d.view.generation));
    assert!(next.view.markdown.is_empty());
}
