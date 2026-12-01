use super::super::*;

impl MijiaClient {
    pub(in crate::xiaomi) fn for_test(base: &str, timeout: Duration) -> Self {
        assert_eq!(Url::parse(base).unwrap().host_str(), Some("127.0.0.1"));
        // Start with redirects enabled so the production builder must turn them off.
        let builder = HttpClient::builder()
            .proxy(None)
            .redirect_policy(RedirectPolicy::Limit(1));
        Self::build(base, timeout, builder).unwrap()
    }
}
