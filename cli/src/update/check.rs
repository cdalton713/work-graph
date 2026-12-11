use super::Result;
use reqwest::blocking::Client;
use std::time::Duration;

pub(crate) fn client(https_only: bool) -> Result<Client> {
    let mut builder = Client::builder()
        .https_only(https_only)
        .user_agent("wg-updater")
        .timeout(Duration::from_secs(12));
    if !https_only {
        // The development fixtures listen only on loopback.
        builder = builder
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
    }
    Ok(builder.build()?)
}
