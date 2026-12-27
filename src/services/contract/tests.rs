use super::*;
use std::io::{Read, Write};
use std::time::Duration;

fn term(source: Source, key: &str, op: Op, value: &str) -> Condition {
    Condition {
        source,
        key: key.into(),
        op,
        value: value.into(),
    }
}

fn design() -> Design {
    let mut d: Design = serde_json::from_str(
        r#"{"status":"200","example":"original","delay":"0","description":"legacy"}"#,
    )
    .unwrap();
    assert_eq!(d.fallback.example, "original");
    d.replies.push(Reply {
        id: "first".into(),
        name: "pending".into(),
        status: "202".into(),
        example: "accepted".into(),
        model: Model {
            params: vec![Field {
                source: Source::Header,
                key: "X-Case".into(),
                example: "first".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    });
    d.replies.push(Reply {
        id: "next".into(),
        name: "missing".into(),
        status: "404".into(),
        example: "missing".into(),
        ..Default::default()
    });
    d.rules.push(Rule {
        enabled: true,
        target: "first".into(),
        terms: vec![
            term(Source::Method, "", Op::Eq, "post"),
            term(Source::Path, "1", Op::Eq, "A+1"),
            term(Source::Query, "q", Op::Eq, "a b"),
            term(Source::Header, "x-flag", Op::Starts, "yes"),
            term(Source::Cookie, "stage", Op::Present, ""),
            term(Source::Body, "items[0].qty", Op::Ge, "2"),
        ],
        ..Default::default()
    });
    d.rules.push(Rule {
        enabled: true,
        target: "next".into(),
        any: true,
        terms: vec![
            term(Source::Query, "q", Op::Contains, "b"),
            term(Source::Form, "q", Op::Eq, "编号 1"),
            term(Source::Body, "items[].id", Op::Eq, "42"),
        ],
        ..Default::default()
    });
    d.rules.push(Rule {
        enabled: false,
        target: "next".into(),
        terms: vec![term(Source::Query, "ignored", Op::Missing, "")],
        ..Default::default()
    });
    d
}

#[tokio::test]
async fn conditional_loopback_handles_priority_fallback_and_isolated_routes() {
    let d = design();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = server.local_addr().unwrap();
    let token = tokio_util::sync::CancellationToken::new();
    let router = mock::Plan::compile(&d)
        .unwrap()
        .router("/a".into(), token.clone());
    let stop = token.clone();
    let handle = tokio::spawn(async move {
        axum::serve(server, router)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    let run=tokio::task::spawn_blocking(move||{
        let request=|path:&str,ct:&str,body:&str|{
            let mut s=std::net::TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            write!(s,"POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: {ct}\r\nX-Flag: yesplease\r\nCookie: k=v; stage=test\r\n\r\n{body}",body.len()).unwrap();
            let mut raw=String::new();s.read_to_string(&mut raw).unwrap();raw
        };
        let json="application/json";
        let path="/a/orders/A%2B1?q=other&q=a+b";
        let ok=request(path,json,r#"{"items":[{"qty":2}]}"#);
        assert!(ok.starts_with("HTTP/1.1 202")&&ok.contains("x-case: first")&&ok.ends_with("accepted"),"{ok}");
        assert!(request(path,json,r#"{"items":[{"qty":1}]}"#).ends_with("missing"));
        assert!(request("/a",json,r#"{"items":[{"id":42}]}"#).ends_with("missing"));
        assert!(request("/a","application/x-www-form-urlencoded","q=%E7%BC%96%E5%8F%B7+1").ends_with("missing"));
        assert!(request("/a",json,"{").ends_with("original"));
        assert!(request("/b",json,"{}").starts_with("HTTP/1.1 404"));
        assert!(request("/a",json,&"x".repeat(256*1024+1)).starts_with("HTTP/1.1 413"));
    }).await;
    token.cancel();
    tokio::time::timeout(Duration::from_secs(3), handle)
        .await
        .unwrap()
        .unwrap();
    run.unwrap();
}

#[test]
fn model_roundtrip_uses_ids_and_validates_bad_mock_settings() {
    let original = design();
    let mut d: Design = serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(d.fallback.status, "200");
    assert_eq!(d.rules[0].target, d.replies[0].id);
    d.replies[0].name = "renamed".into();
    assert!(mock::Plan::compile(&d).is_ok());
    d.replies[0].model.params[0].example = "unsafe\r\nX: 1".into();
    assert!(mock::Plan::compile(&d).is_err());
    d.replies[0].model.params.clear();
    d.rules[0].terms.clear();
    assert!(mock::Plan::compile(&d).is_err());
    d.rules[0].enabled = false;
    d.replies.pop();
    assert!(mock::Plan::compile(&d).is_err());
}

#[test]
fn field_and_schema_inference_roundtrip_without_live_values() {
    let sample = r#"{"x/y":{"~id":123},"arr":[{"code":1,"note":"private-sample"},{"code":2}]}"#;
    let mut m = Model {
        format: Format::Json,
        ..Default::default()
    };
    m.params = shape::infer(&shape::parse(sample, m.format).unwrap()).unwrap();
    assert!(
        !serde_json::to_string(&m)
            .unwrap()
            .contains("private-sample")
    );
    assert!(
        m.params
            .iter()
            .any(|f| f.key == "$/arr/*/note" && !f.required)
    );
    m.schema = shape::render(&shape::build(&m).unwrap()).unwrap();
    shape::check(&m, sample).unwrap();
    let generated = shape::generate(&m).unwrap();
    shape::check(&m, &generated).unwrap();
    assert!(shape::check(&m, &sample.replace("\"code\":2", "\"code\":false")).is_err());
    assert!(shape::check(&m, &sample.replace("123", "null")).is_err());
    assert!(shape::parse(&"a".repeat(shape::MAX_BODY + 1), Format::Json).is_err());
}
#[test]
fn inline_schema_checks_ranges_and_does_not_report_the_input() {
    let mut m=Model{schema:r#"{"type":"object","properties":{"total":{"type":"number","minimum":1},"type":{"enum":["sale"]}},"required":["total"]}"#.into(),..Default::default()};
    shape::check(&m, r#"{"total":1}"#).unwrap();
    assert!(shape::check(&m, r#"{"total":0}"#).is_err());
    let err = shape::check(&m, r#"{"total":"never-print"}"#).unwrap_err();
    assert!(err.contains("total") && !err.contains("never-print"));
    m.schema = r#"{"$ref":"file:///never-read"}"#.into();
    assert!(shape::check(&m, "{}").is_err());
    m.schema = r#"{"type":"string","pattern":"["}"#.into();
    assert!(shape::check(&m, "{}").is_err());
}
#[test]
fn xml_binary_and_headers() {
    let xml = r#"<order id="7"><item>A</item><item>B</item></order>"#;
    let fields = shape::infer(&shape::parse(xml, Format::Xml).unwrap()).unwrap();
    assert!(fields.iter().any(|f| f.key == "$/order/@id"));
    assert!(fields.iter().any(|f| f.key == "$/order/item/*"));
    let m = Model {
        params: fields,
        format: Format::Xml,
        ..Default::default()
    };
    let xml_sample = shape::generate(&m).unwrap();
    shape::check(&m, &xml_sample).unwrap();
    assert!(
        shape::parse(
            "<!DOCTYPE item [<!ENTITY x 'fake'>]><item>&x;</item>",
            Format::Xml
        )
        .is_err()
    );
    assert!(shape::parse("AAEC", Format::Binary).is_ok());
    assert!(shape::parse("!", Format::Binary).is_err());
    let mut d = design();
    d.replies[0].model.params[0].required = true;
    let mut r = HttpResponse {
        status: 202,
        ..Default::default()
    };
    assert!(check_response(&d, &r).is_err());
    r.headers.insert("x-case".into(), "value".into());
    assert!(check_response(&d, &r).is_ok());
    r.status = 500;
    assert!(check_response(&d, &r).is_err());
}

#[test]
fn optional_parent_and_same_status_responses_preserve_required_children() {
    let mut d = Design::default();
    let model = Model {
        params: vec![
            Field {
                source: Source::Body,
                key: "order".into(),
                kind: Kind::Object,
                ..Default::default()
            },
            Field {
                source: Source::Body,
                key: "order.id".into(),
                kind: Kind::Integer,
                required: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert!(shape::check(&model, "{}").is_ok());
    assert!(shape::check(&model, r#"{"order":{}}"#).is_err());
    d.replies.push(Reply {
        id: "order".into(),
        model,
        ..Default::default()
    });
    let mut r = HttpResponse {
        status: 200,
        body: r#"{"order":{"id":"invalid"}}"#.into(),
        ..Default::default()
    };
    assert!(check_response(&d, &r).is_err());
    r.body = r#"{"order":{"id":1}}"#.into();
    assert!(check_response(&d, &r).is_ok());
}

#[test]
fn mock_rejects_invalid_paths_and_bodyless_status() {
    let mut d = design();
    d.rules[0].terms[1].key = "not-a-number".into();
    assert!(mock::Plan::compile(&d).is_err());
    d.rules.clear();
    d.fallback.status = "204".into();
    assert!(mock::Plan::compile(&d).is_err());
    d.fallback.example.clear();
    assert!(mock::Plan::compile(&d).is_ok());
    d.fallback.status = "201".into();
    d.fallback.model.format = Format::Binary;
    d.fallback.example = "invalid!".into();
    assert!(mock::Plan::compile(&d).is_err());
    d.fallback.example = "AAEC".into();
    assert!(mock::Plan::compile(&d).is_ok());
}
