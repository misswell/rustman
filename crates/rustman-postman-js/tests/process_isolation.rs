use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use rustman_postman_js::{
    Header, RequestView, ResponseView, ScriptInfo, ScriptInput, VariableScopes,
    execute_with_subrequests_isolated,
};
use tokio_util::sync::CancellationToken;

fn input() -> ScriptInput {
    ScriptInput {
        scopes: VariableScopes::default(),
        request: RequestView::default(),
        response: None,
        request_cookies: Vec::new(),
        cookies: Vec::new(),
        info: ScriptInfo::default(),
    }
}

#[tokio::test]
async fn scripts_and_subrequests_run_through_the_helper_process() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handler_calls = calls.clone();
    let handler: rustman_postman_js::SubrequestHandler = Arc::new(move |request, _cancel| {
        let calls = handler_calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(request.url, "https://nested.example.test/");
            Ok(ResponseView {
                code: 201,
                status: "Created".to_owned(),
                response_time: 7,
                headers: vec![Header {
                    key: "X-Child".to_owned(),
                    value: "yes".to_owned(),
                }],
                body: r#"{"ok":true}"#.to_owned(),
            })
        })
    });
    let output = execute_with_subrequests_isolated(
        input(),
        r#"
        pm.test("isolated", () => pm.expect(true).to.eql(true));
        const response = await pm.sendRequest("https://nested.example.test/");
        pm.test("subrequest", () => pm.expect(response).to.not.be.null);
        pm.test("status", () => pm.expect(response.code).to.eql(201));
        "#
        .to_owned(),
        CancellationToken::new(),
        Duration::from_secs(2),
        handler,
    )
    .await
    .unwrap();
    assert!(output.error.is_none(), "{:?}", output.error);
    assert_eq!(
        output
            .tests
            .iter()
            .map(|test| (test.name.as_str(), test.passed))
            .collect::<Vec<_>>(),
        [("isolated", true), ("subrequest", true), ("status", true)]
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_fresh_helper_is_used_after_each_script_and_timeouts_do_not_poison_it() {
    let complete = execute_with_subrequests_isolated(
        input(),
        r#"pm.test("first", () => pm.expect(true).to.eql(true));"#.to_owned(),
        CancellationToken::new(),
        Duration::from_secs(2),
        Arc::new(|_, _| Box::pin(async { Ok(ResponseView::default()) })),
    )
    .await
    .unwrap();
    assert_eq!(complete.tests.len(), 1);

    let timed_out = execute_with_subrequests_isolated(
        input(),
        "while (true) {}".to_owned(),
        CancellationToken::new(),
        Duration::from_millis(20),
        Arc::new(|_, _| Box::pin(async { Ok(ResponseView::default()) })),
    )
    .await;
    assert!(timed_out.is_err());

    let recovered = execute_with_subrequests_isolated(
        input(),
        r#"pm.test("after timeout", () => pm.expect(true).to.eql(true));"#.to_owned(),
        CancellationToken::new(),
        Duration::from_secs(2),
        Arc::new(|_, _| Box::pin(async { Ok(ResponseView::default()) })),
    )
    .await
    .unwrap();
    assert_eq!(recovered.tests.len(), 1);
}

#[tokio::test]
async fn cancelling_the_parent_terminates_the_helper_immediately() {
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        trigger.cancel();
    });
    let started = Instant::now();
    let error = execute_with_subrequests_isolated(
        input(),
        "while (true) {}".to_owned(),
        cancel,
        Duration::from_secs(2),
        Arc::new(|_, _| Box::pin(async { Ok(ResponseView::default()) })),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, rustman_postman_js::ScriptError::Timeout));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "cancellation waited for the script budget"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_crashed_helper_does_not_take_down_the_parent_and_the_next_script_recovers() {
    let error = rustman_postman_js::execute_with_subrequests_isolated_at(
        std::path::PathBuf::from("/bin/false"),
        input(),
        r#"pm.test("never runs", () => pm.expect(true).to.eql(true));"#.to_owned(),
        CancellationToken::new(),
        Duration::from_secs(2),
        Arc::new(|_, _| Box::pin(async { Ok(ResponseView::default()) })),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, rustman_postman_js::ScriptError::Worker(_)));

    let recovered = execute_with_subrequests_isolated(
        input(),
        r#"pm.test("fresh helper", () => pm.expect(true).to.eql(true));"#.to_owned(),
        CancellationToken::new(),
        Duration::from_secs(2),
        Arc::new(|_, _| Box::pin(async { Ok(ResponseView::default()) })),
    )
    .await
    .unwrap();
    assert_eq!(recovered.tests.len(), 1);
}
