//! URL 解析与相对路径解析测试。

use mynux_crawl::Url;

#[test]
fn parse_absolute_url() {
    let u = Url::parse("https://Example.com:8080/a/b?x=1#frag").unwrap();
    assert_eq!(u.scheme(), "https");
    assert_eq!(u.host(), "example.com");
    assert_eq!(u.port(), Some(8080));
    assert_eq!(u.path(), "/a/b");
    assert_eq!(u.query(), "x=1");
    assert!(u.is_https());
}

#[test]
fn parse_default_port() {
    let u = Url::parse("http://example.org/").unwrap();
    assert_eq!(u.port(), None);
    assert_eq!(u.default_port(), Some(80));
    assert!(u.is_http());
}

#[test]
fn reject_missing_scheme() {
    assert!(Url::parse("example.com/path").is_err());
    assert!(Url::parse("").is_err());
}

#[test]
fn resolve_relative_cases() {
    let base = Url::parse("https://example.com/docs/a/index.html").unwrap();
    let cases = [
        ("../b.html", "https://example.com/docs/b.html"),
        ("./c.html", "https://example.com/docs/a/c.html"),
        ("/root.html", "https://example.com/root.html"),
        ("https://other.com/x", "https://other.com/x"),
        ("//cdn.example.com/lib.js", "https://cdn.example.com/lib.js"),
        ("?y=2", "https://example.com/docs/a/index.html?y=2"),
        ("#frag", "https://example.com/docs/a/index.html"),
    ];
    for (rel, expected) in cases {
        let got = Url::resolve(&base, rel).unwrap().as_str();
        assert_eq!(got, expected, "rel={}", rel);
    }
}

#[test]
fn resolve_dot_dot_normalization() {
    let base = Url::parse("http://host/a/b/c/").unwrap();
    let got = Url::resolve(&base, "../../../up").unwrap();
    assert_eq!(got.as_str(), "http://host/up");
}

#[test]
fn resolve_absolute_path_preserves_host() {
    let base = Url::parse("http://host/old").unwrap();
    let got = Url::resolve(&base, "/new").unwrap();
    assert_eq!(got.host(), "host");
    assert_eq!(got.path(), "/new");
}
