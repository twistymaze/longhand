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
    d.request_update();
    assert!(d.view.updating);
    assert!(d.due(now));
    d.invalidate();
    assert!(!d.view.updating);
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

#[tokio::test]
async fn stop_cancels_an_in_flight_request_without_waiting_for_the_reply() {
    let mut draft = active();
    draft.view.markdown = "Provisional".into();
    draft.disclose(Instant::now());
    let (release, response) = tokio::sync::oneshot::channel::<String>();
    let (started, dispatched) = tokio::sync::oneshot::channel();
    let token = draft.cancel.clone();
    let request = tokio::spawn(async move {
        token
            .run_until_cancelled(async {
                started.send(()).unwrap();
                response.await.unwrap()
            })
            .await
    });
    dispatched.await.unwrap();
    draft.freeze();
    assert_eq!(request.await.unwrap(), None);
    assert!(release.send("Late reply".into()).is_err());
    assert_eq!(draft.view.markdown, "Provisional");
}
