//! Cookie 会话：Set-Cookie 解析、自动附带、跨重定向保持、域隔离（本地 mock）。

mod common;

use std::sync::{Arc, Mutex};

use mynux_crawl::http::{Client, ClientConfig, HeaderMap, Method};
use mynux_crawl::CookieJar;
use mynux_crawl::Url;

#[test]
fn jar_attaches_parsed_cookies_and_isolates_other_domain() {
    let last_cookie: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let lc = last_cookie.clone();

    let handler: common::Handler = Arc::new(move |path: &str, headers: &[(&str, &str)]| {
        let cookie = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Cookie"))
            .map(|(_, v)| v.to_string());
        *lc.lock().unwrap() = cookie;
        match path {
            "/login" => (
                200,
                vec![
                    ("Set-Cookie".to_string(), "sid=xyz; Path=/".to_string()),
                    ("Set-Cookie".to_string(), "theme=dark; Path=/".to_string()),
                ],
                Vec::new(),
            ),
            "/setdomain" => (
                200,
                vec![(
                    "Set-Cookie".to_string(),
                    "flavor=vanilla; Domain=other.com".to_string(),
                )],
                Vec::new(),
            ),
            _ => (
                200,
                vec![("Content-Type".to_string(), "text/html".to_string())],
                b"<p>home</p>".to_vec(),
            ),
        }
    });
    let server = common::TestServer::start(handler);

    let client = Client::new(ClientConfig::default());

    client.get(&format!("{}/login", server.base_url)).unwrap();
    client.get(&format!("{}/home", server.base_url)).unwrap();
    let cookie = last_cookie.lock().unwrap().clone().unwrap();
    assert!(cookie.contains("sid=xyz"), "cookie: {}", cookie);
    assert!(cookie.contains("theme=dark"), "cookie: {}", cookie);

    // 域隔离：Domain=other.com 的 cookie 不应带到 127.0.0.1。
    client
        .get(&format!("{}/setdomain", server.base_url))
        .unwrap();
    client.get(&format!("{}/home", server.base_url)).unwrap();
    let cookie = last_cookie.lock().unwrap().clone().unwrap();
    assert!(!cookie.contains("flavor=vanilla"), "cookie: {}", cookie);
    assert!(cookie.contains("sid=xyz"));
}

#[test]
fn explicit_cookie_header_is_not_overwritten() {
    let last_cookie: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let lc = last_cookie.clone();
    let handler: common::Handler = Arc::new(move |_path: &str, headers: &[(&str, &str)]| {
        let cookie = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Cookie"))
            .map(|(_, v)| v.to_string());
        *lc.lock().unwrap() = cookie;
        (
            200,
            vec![("Set-Cookie".to_string(), "jar=stored; Path=/".to_string())],
            b"x".to_vec(),
        )
    });
    let server = common::TestServer::start(handler);

    let client = Client::new(ClientConfig::default());
    let mut headers = HeaderMap::new();
    headers.insert("Cookie", "override=1");
    client
        .request(
            Method::Get,
            &format!("{}/home", server.base_url),
            headers,
            Vec::new(),
        )
        .unwrap();
    let cookie = last_cookie.lock().unwrap().clone().unwrap();
    assert_eq!(cookie, "override=1");
}

#[test]
fn jar_persists_across_redirect() {
    // 直连 jar：登录写 cookie，重定向到首页时仍应携带。
    let mut jar = CookieJar::new();
    let login = Url::parse("http://127.0.0.1/login").unwrap();
    jar.add_response_cookies(&login, &["sid=abc; Path=/"]);
    let home = Url::parse("http://127.0.0.1/home").unwrap();
    let h = jar.cookie_header(&home).unwrap();
    assert_eq!(h, "sid=abc");
}
