use crate::config::ProxyConfig;
use reqwest::{Client, Proxy, Url};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const TRACE_URL: &str = "https://www.cloudflare.com/cdn-cgi/trace";
const TCP_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

pub struct ProxyCheckReport {
    pub ok: bool,
    pub lines: Vec<String>,
}

struct Trace {
    ip: String,
    location: String,
    elapsed_ms: u128,
}

pub fn run(config: &ProxyConfig) -> ProxyCheckReport {
    let host = config.host.trim();
    if host.is_empty() {
        return failure("[!] proxy host is empty");
    }

    let address = format!("{host}:{}", config.port);
    let mut lines = Vec::new();

    let started = Instant::now();
    let resolved = match address.to_socket_addrs().ok().and_then(|mut addresses| addresses.next()) {
        Some(resolved) => resolved,
        None => return failure(&format!("[!] cannot resolve {address}")),
    };
    match TcpStream::connect_timeout(&resolved, TCP_TIMEOUT) {
        Ok(_) => lines.push(format!(
            "[+] TCP connection to {address} is open ({} ms)",
            started.elapsed().as_millis()
        )),
        Err(error) => return failure(&format!("[!] cannot connect to {address}: {error}")),
    }

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => return failure(&format!("[!] could not start the check: {error}")),
    };

    let direct = runtime.block_on(fetch_trace(None));
    match &direct {
        Ok(trace) => lines.push(format!(
            "[*] Your real IP without the proxy: {} ({})",
            trace.ip, trace.location
        )),
        Err(error) => lines.push(format!("[!] direct request failed, no internet? {error}")),
    }

    let proxy_url = match proxy_url(config) {
        Ok(url) => url,
        Err(error) => {
            lines.push(format!("[!] {error}"));
            return ProxyCheckReport { ok: false, lines };
        }
    };

    match runtime.block_on(fetch_trace(Some(proxy_url))) {
        Ok(via) => {
            lines.push(format!(
                "[+] Request through the proxy succeeded in {} ms, exit IP {} ({})",
                via.elapsed_ms, via.ip, via.location
            ));
            match direct {
                Ok(real) if real.ip == via.ip => {
                    lines.push(
                        "[!] Exit IP matches your real IP, traffic is NOT going through the proxy"
                            .to_string(),
                    );
                    ProxyCheckReport { ok: false, lines }
                }
                _ => {
                    lines.push("[+] Traffic goes through the proxy".to_string());
                    ProxyCheckReport { ok: true, lines }
                }
            }
        }
        Err(error) => {
            lines.push(format!("[!] request through the proxy failed: {error}"));
            ProxyCheckReport { ok: false, lines }
        }
    }
}

fn failure(message: &str) -> ProxyCheckReport {
    ProxyCheckReport {
        ok: false,
        lines: vec![message.to_string()],
    }
}

fn proxy_url(config: &ProxyConfig) -> Result<String, String> {
    let mut url = Url::parse(&format!("socks5h://{}:{}", config.host.trim(), config.port))
        .map_err(|error| format!("invalid proxy address: {error}"))?;
    if !config.username.is_empty() {
        url.set_username(&config.username)
            .map_err(|_| "could not set the proxy username".to_string())?;
    }
    if !config.password.is_empty() {
        url.set_password(Some(&config.password))
            .map_err(|_| "could not set the proxy password".to_string())?;
    }
    Ok(url.to_string())
}

async fn fetch_trace(proxy: Option<String>) -> Result<Trace, String> {
    let mut builder = Client::builder()
        .user_agent("stalker-launcher-rs")
        .timeout(HTTP_TIMEOUT);
    if let Some(url) = proxy {
        let proxy = Proxy::all(url).map_err(|error| error.to_string())?;
        builder = builder.proxy(proxy);
    }
    let client = builder.build().map_err(|error| error.to_string())?;

    let started = Instant::now();
    let body = client
        .get(TRACE_URL)
        .send()
        .await
        .map_err(|error| error.to_string())?
        .error_for_status()
        .map_err(|error| error.to_string())?
        .text()
        .await
        .map_err(|error| error.to_string())?;
    let elapsed_ms = started.elapsed().as_millis();

    let field = |key: &str| {
        body.lines()
            .find_map(|line| line.strip_prefix(key))
            .map(|value| value.trim().to_string())
    };
    let ip = field("ip=").ok_or_else(|| "no IP in the response".to_string())?;
    let location = field("loc=").unwrap_or_else(|| "unknown location".to_string());

    Ok(Trace {
        ip,
        location,
        elapsed_ms,
    })
}
