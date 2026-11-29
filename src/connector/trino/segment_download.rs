//! One bounded, credential-free attempt. Retry and ACK policy belong to the reader.
use super::spooling::{Encoding, MAX_SEGMENT, Source, Spec};
use super::{
    raw,
    transport::{Runtime, Transport},
};
use crate::{export::budget, tls::Trust};
use anyhow::{Result, ensure};
use base64::Engine;
use reqwest::{
    Client,
    header::{HeaderMap, LOCATION},
};
use rustls::ClientConfig;
use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

type PooledClient = (String, u64, Arc<ClientConfig>, Client);

#[derive(Clone)]
pub(super) struct Control {
    pub scope: Arc<Transport>,
    pub requested: Arc<AtomicBool>,
    pub external: Option<Arc<AtomicBool>>,
    pub allowance: Arc<budget::Allowance>,
    pub trust: Trust,
    pub timeout: Duration,
    pub threads: Arc<super::segment_threads::Threads>,
    runtime: Arc<OnceLock<Arc<Runtime>>>,
    /// Single-origin pooled client so keep-alive connections are reused across
    /// segments on the same storage origin without accumulating idle sockets
    /// across origins against `Transport`'s socket limit.
    client: Arc<Mutex<Option<PooledClient>>>,
}
impl Control {
    pub fn new(
        scope: Arc<Transport>,
        requested: Arc<AtomicBool>,
        external: Option<Arc<AtomicBool>>,
        allowance: Arc<budget::Allowance>,
        trust: Trust,
        timeout: Duration,
        threads: Arc<super::segment_threads::Threads>,
    ) -> Self {
        Self {
            scope,
            requested,
            external,
            allowance,
            trust,
            timeout,
            threads,
            runtime: Arc::new(OnceLock::new()),
            client: Arc::new(Mutex::new(None)),
        }
    }

    fn runtime(&self) -> Result<Arc<Runtime>> {
        if let Some(runtime) = self.runtime.get() {
            return Ok(runtime.clone());
        }
        let created = Arc::new(Runtime::new()?);
        let _ = self.runtime.set(created);
        Ok(self.runtime.get().expect("initialized runtime").clone())
    }

    fn pooled_client(&self, url: &url::Url) -> Result<Client> {
        let origin = url.origin().ascii_serialization();
        let (mut tls, mut generation) = self.trust.client_config_with_generation()?;
        let mut slot = crate::sync::LockExt::lock_unpoisoned(&*self.client);
        if let Some((cached_origin, cached_gen, cached_tls, client)) = slot.as_ref() {
            if cached_origin == &origin
                && (*cached_gen > generation || Arc::ptr_eq(cached_tls, &tls))
            {
                return Ok(client.clone());
            }
            if *cached_gen > generation {
                drop(slot);
                let refreshed = self.trust.client_config_with_generation()?;
                tls = refreshed.0;
                generation = refreshed.1;
                slot = crate::sync::LockExt::lock_unpoisoned(&*self.client);
                if let Some((cached_origin, cached_gen, cached_tls, client)) = slot.as_ref()
                    && cached_origin == &origin
                    && (*cached_gen > generation || Arc::ptr_eq(cached_tls, &tls))
                {
                    return Ok(client.clone());
                }
            }
        }
        *slot = None;
        let created = self.client(&tls)?;
        *slot = Some((origin, generation, tls, created.clone()));
        Ok(created)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            !self.scope.is_closed()
                && !self.requested.load(Ordering::SeqCst)
                && !self
                    .external
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::SeqCst)),
            crate::export::Cancelled
        );
        Ok(())
    }
    pub fn delay(&self, duration: Duration, deadline: Option<Instant>) -> Result<()> {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.check()?;
            ensure!(
                deadline.is_none_or(|d| Instant::now() < d),
                "Trino segment deadline expired"
            );
            std::thread::sleep(
                end.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(25)),
            );
        }
        self.check()
    }
    fn client(&self, tls: &ClientConfig) -> Result<Client> {
        let scope = self.scope.clone();
        let allowance = self.allowance.clone();
        Ok(Client::builder()
            .tcp_connection_control(move |socket| {
                let lease = scope.register(socket)?;
                Ok(Arc::new((lease, allowance.clone())) as Arc<dyn Send + Sync>)
            })
            .http1_max_buf_size(1024 * 1024)
            .pool_max_idle_per_host(1)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .use_preconfigured_tls(tls.clone())
            .timeout(self.timeout)
            .connect_timeout(self.timeout)
            .build()?)
    }
    pub fn attempt(&self, spec: &Spec) -> std::result::Result<Decoded, Failure> {
        self.check().map_err(Failure::terminal)?;
        spec.check_expiry().map_err(Failure::terminal)?;
        let wire = match &spec.source {
            Source::Inline(text) => {
                let mut bytes = vec![0; spec.wire_size];
                let size = base64::engine::general_purpose::STANDARD
                    .decode_slice(text, &mut bytes)
                    .map_err(|_| {
                        Failure::terminal(anyhow::anyhow!("Invalid inline Trino segment"))
                    })?;
                if size != spec.wire_size {
                    return Err(Failure::terminal(anyhow::anyhow!(
                        "Trino segment size mismatch"
                    )));
                }
                bytes
            }
            Source::Remote(url) => self.get(
                url.clone(),
                spec.headers.clone(),
                Some(spec.wire_size),
                MAX_SEGMENT,
                spec,
                Instant::now() + self.timeout,
            )?,
        };
        self.check().map_err(Failure::terminal)?;
        let bytes = if spec.encoding == Encoding::Lz4
            && let Some(size) = spec.decoded_size
        {
            let mut output = vec![0; size];
            let written = lz4_flex::block::decompress_into(&wire, &mut output)
                .map_err(|_| Failure::terminal(anyhow::anyhow!("Invalid Trino LZ4 segment")))?;
            if written != size {
                return Err(Failure::terminal(anyhow::anyhow!(
                    "Trino decompressed size mismatch"
                )));
            }
            output
        } else {
            wire
        };
        self.check().map_err(Failure::terminal)?;
        let rows = raw::Rows::from_json_bytes(bytes)
            .map_err(|_| Failure::terminal(anyhow::anyhow!("Invalid Trino segment JSON")))?;
        Ok(Decoded {
            rows,
            _allowance: self.allowance.clone(),
        })
    }
    fn get(
        &self,
        mut url: url::Url,
        mut headers: HeaderMap,
        exact: Option<usize>,
        max: usize,
        spec: &Spec,
        deadline: Instant,
    ) -> std::result::Result<Vec<u8>, Failure> {
        let runtime = self.runtime().map_err(Failure::terminal)?;
        runtime
            .block_on(self.scope.run(async {
                let result = async {
                    for redirect in 0..=2 {
                        self.check().map_err(Failure::terminal)?;
                        spec.check_expiry().map_err(Failure::terminal)?;
                        if deadline.saturating_duration_since(Instant::now()).is_zero() {
                            return Err(Failure::retry("Trino segment request timed out"));
                        }
                        let client = self.pooled_client(&url).map_err(Failure::terminal)?;
                        self.check().map_err(Failure::terminal)?;
                        spec.check_expiry().map_err(Failure::terminal)?;
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return Err(Failure::retry("Trino segment request timed out"));
                        }
                        let mut response = client
                            .get(url.clone())
                            .headers(headers.clone())
                            .header("Accept-Encoding", "identity")
                            .timeout(remaining)
                            .send()
                            .await
                            .map_err(|_| Failure::retry("Trino segment request failed"))?;
                        let status = response.status();
                        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                            if redirect == 2 {
                                return Err(Failure::terminal(anyhow::anyhow!(
                                    "Trino segment exceeded its redirect limit"
                                )));
                            }
                            let location = response
                                .headers()
                                .get(LOCATION)
                                .and_then(|v| v.to_str().ok())
                                .ok_or_else(|| {
                                    Failure::terminal(anyhow::anyhow!(
                                        "Invalid Trino segment redirect"
                                    ))
                                })?;
                            if location.len() > 16384 {
                                return Err(Failure::terminal(anyhow::anyhow!(
                                    "Trino segment redirect exceeds its size limit"
                                )));
                            }
                            let next = url.join(location).map_err(|_| {
                                Failure::terminal(anyhow::anyhow!("Invalid Trino segment redirect"))
                            })?;
                            let next = super::spooling::resource(next.as_str())
                                .map_err(Failure::terminal)?;
                            if url.origin() != next.origin() {
                                headers.clear();
                            }
                            url = next;
                            continue;
                        }
                        if !status.is_success() {
                            return Err(Failure {
                                retryable: matches!(
                                    status.as_u16(),
                                    408 | 429 | 500 | 502 | 503 | 504
                                ),
                                error: anyhow::anyhow!(
                                    "Trino segment returned HTTP {}",
                                    status.as_u16()
                                ),
                            });
                        }
                        if let Some(length) = response.content_length()
                            && (length > max as u64 || exact.is_some_and(|n| n as u64 != length))
                        {
                            return Err(Failure::terminal(anyhow::anyhow!(
                                "Trino segment size mismatch"
                            )));
                        }
                        if response
                            .headers()
                            .get("content-encoding")
                            .is_some_and(|h| h.as_bytes() != b"identity")
                        {
                            return Err(Failure::terminal(anyhow::anyhow!(
                                "Unexpected Trino segment content encoding"
                            )));
                        }
                        let mut bytes = Vec::with_capacity(exact.unwrap_or(max));
                        loop {
                            self.check().map_err(Failure::terminal)?;
                            let chunk = tokio::time::timeout_at(
                                tokio::time::Instant::from_std(deadline),
                                response.chunk(),
                            )
                            .await
                            .map_err(|_| Failure::retry("Trino segment body timed out"))?
                            .map_err(|_| Failure::retry("Trino segment body failed"))?;
                            let Some(chunk) = chunk else { break };
                            if chunk.len() > max.saturating_sub(bytes.len())
                                || exact
                                    .is_some_and(|n| chunk.len() > n.saturating_sub(bytes.len()))
                            {
                                return Err(Failure::terminal(anyhow::anyhow!(
                                    "Trino segment exceeds its declared size"
                                )));
                            }
                            bytes.extend_from_slice(&chunk);
                        }
                        if exact.is_some_and(|n| n != bytes.len()) {
                            return Err(Failure::retry("Trino segment body ended early"));
                        }
                        return Ok(bytes);
                    }
                    unreachable!()
                }
                .await;
                // Transport::run carries only cancellation errors. Preserve attempt classification separately.
                Ok(result)
            }))
            .map_err(Failure::terminal)?
    }
    pub fn ack(&self, spec: &Spec) -> Result<bool> {
        self.check()?;
        let Some(url) = &spec.ack else {
            return Ok(true);
        };
        let _activity = self.scope.activity()?;
        let deadline = Instant::now() + Duration::from_secs(1);
        for attempt in 0..3 {
            self.check()?;
            if attempt > 0
                && self
                    .delay(
                        Duration::from_millis(if attempt == 1 { 100 } else { 250 }),
                        Some(deadline),
                    )
                    .is_err()
            {
                self.check()?;
                return Ok(false);
            }
            match self.get(
                url.clone(),
                spec.headers.clone(),
                None,
                8192,
                spec,
                deadline,
            ) {
                Ok(_) => {
                    self.check()?;
                    return Ok(true);
                }
                Err(failure) => {
                    self.check()?;
                    if !failure.retryable || Instant::now() >= deadline {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(false)
    }
}
pub(super) struct Decoded {
    pub rows: raw::Rows,
    _allowance: Arc<budget::Allowance>,
}
pub(super) struct Failure {
    pub error: anyhow::Error,
    pub retryable: bool,
}
impl Failure {
    fn terminal(error: anyhow::Error) -> Self {
        Self {
            error,
            retryable: false,
        }
    }
    fn retry(message: &str) -> Self {
        Self {
            error: anyhow::anyhow!("{}", message),
            retryable: true,
        }
    }
}
