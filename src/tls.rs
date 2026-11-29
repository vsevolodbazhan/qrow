//! TLS for database connections and sign-in providers.
//!
//! The application trusts the certificate authorities of the operating
//! system. On macOS and Linux, Qrow reads the system trust store. On Windows,
//! Windows verifies the chain: it installs a missing trusted root when it
//! needs one, which a copy of the root store cannot do. Tests trust a
//! synthetic authority only.
use anyhow::{Context, Result};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use rustls_pki_types::{CertificateDer, ServerName, pem::PemObject};
use std::{
    net::TcpStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub type TlsStream = StreamOwned<ClientConnection, TcpStream>;

const SYSTEM_CONFIG_TTL: Duration = Duration::from_secs(60);

static SYSTEM_CONFIG: Mutex<Option<(Instant, u64, Arc<ClientConfig>)>> = Mutex::new(None);
static SYSTEM_CONFIG_GENERATION: AtomicU64 = AtomicU64::new(1);
static SYSTEM_REFRESH: Mutex<()> = Mutex::new(());

/// The certificate authorities that verify servers.
#[derive(Clone)]
pub struct Trust {
    authorities: Authorities,
    config: Option<Arc<Mutex<Option<Arc<ClientConfig>>>>>,
}

#[derive(Clone)]
enum Authorities {
    System,
    Only(Arc<Vec<CertificateDer<'static>>>),
}

impl Default for Trust {
    fn default() -> Self {
        Self::system()
    }
}

impl std::fmt::Debug for Trust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.authorities {
            Authorities::System => f.write_str("Trust::System"),
            Authorities::Only(certificates) => write!(f, "Trust::Only({})", certificates.len()),
        }
    }
}

impl Trust {
    /// The authorities of the operating system trust store.
    pub fn system() -> Self {
        Self {
            authorities: Authorities::System,
            config: None,
        }
    }

    /// Only the authorities in a PEM document, for example a test authority.
    pub fn from_pem(pem: &[u8]) -> Result<Self> {
        let certificates = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<Vec<_>, _>>()
            .context("Could not read the PEM certificates")?;
        anyhow::ensure!(
            !certificates.is_empty(),
            "The PEM document contains no certificate"
        );
        Ok(Self {
            authorities: Authorities::Only(Arc::new(certificates)),
            config: Some(Arc::default()),
        })
    }

    pub(crate) fn client_config(&self) -> Result<Arc<ClientConfig>> {
        Ok(self.client_config_with_generation()?.0)
    }

    pub(crate) fn client_config_with_generation(&self) -> Result<(Arc<ClientConfig>, u64)> {
        if let Some(cache) = &self.config {
            if let Some(existing) = crate::sync::LockExt::lock_unpoisoned(cache.as_ref()).clone() {
                return Ok((existing, 0));
            }
            let (built, _) = self.build()?;
            let mut slot = crate::sync::LockExt::lock_unpoisoned(cache.as_ref());
            Ok((slot.get_or_insert(built).clone(), 0))
        } else {
            {
                let slot = crate::sync::LockExt::lock_unpoisoned(&SYSTEM_CONFIG);
                if let Some((loaded_at, generation, config)) = slot.as_ref()
                    && (cfg!(windows) || loaded_at.elapsed() < SYSTEM_CONFIG_TTL)
                {
                    return Ok((config.clone(), *generation));
                }
            }
            let _refresh = crate::sync::LockExt::lock_unpoisoned(&SYSTEM_REFRESH);
            {
                let slot = crate::sync::LockExt::lock_unpoisoned(&SYSTEM_CONFIG);
                if let Some((loaded_at, generation, config)) = slot.as_ref()
                    && (cfg!(windows) || loaded_at.elapsed() < SYSTEM_CONFIG_TTL)
                {
                    return Ok((config.clone(), *generation));
                }
            }
            let (built, cacheable) = self.build()?;
            let generation = SYSTEM_CONFIG_GENERATION.fetch_add(1, Ordering::Relaxed);
            if cacheable {
                let mut slot = crate::sync::LockExt::lock_unpoisoned(&SYSTEM_CONFIG);
                *slot = Some((Instant::now(), generation, built.clone()));
            }
            Ok((built, generation))
        }
    }

    fn build(&self) -> Result<(Arc<ClientConfig>, bool)> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder =
            ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()?;
        #[cfg(windows)]
        if matches!(self.authorities, Authorities::System) {
            use rustls_platform_verifier::BuilderVerifierExt;
            return Ok((
                Arc::new(
                    builder
                        .with_platform_verifier()
                        .context("Could not use the Windows certificate verifier")?
                        .with_no_client_auth(),
                ),
                true,
            ));
        }
        let mut roots = RootCertStore::empty();
        let mut cacheable = true;
        match &self.authorities {
            Authorities::System => {
                let found = rustls_native_certs::load_native_certs();
                cacheable = found.errors.is_empty();
                let (added, _) = roots.add_parsable_certificates(found.certs);
                anyhow::ensure!(
                    added > 0,
                    "Could not read certificate authorities from the system trust store"
                );
            }
            Authorities::Only(certificates) => {
                for certificate in certificates.iter() {
                    roots
                        .add(certificate.clone())
                        .context("Could not use the certificate authority")?;
                }
            }
        }
        let config = builder.with_root_certificates(roots).with_no_client_auth();
        Ok((Arc::new(config), cacheable))
    }

    /// Completes a TLS handshake on `stream` and verifies that the server
    /// certificate is valid for `host`.
    pub fn connect(&self, host: &str, mut stream: TcpStream) -> Result<TlsStream> {
        let name = ServerName::try_from(host.to_owned())
            .with_context(|| format!("{host} is not a valid TLS server name"))?;
        let mut connection = ClientConnection::new(self.client_config()?, name)?;
        while connection.is_handshaking() {
            connection
                .complete_io(&mut stream)
                .with_context(|| format!("TLS handshake with {host} failed"))?;
        }
        Ok(StreamOwned::new(connection, stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_trust_builds_a_client_configuration() {
        // On Windows this is the platform verifier, elsewhere the root store.
        Trust::system().client_config().unwrap();
    }
}
