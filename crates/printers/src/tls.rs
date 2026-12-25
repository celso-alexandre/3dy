use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, IpAddr, PrivateKeyDer, ServerName, UnixTime};
use rustls::{AlertDescription, ClientConfig, ClientConnection, DigitallySignedStruct, Error, SignatureScheme, StreamOwned};
use sha2::{Digest, Sha256};

use crate::model::Reason;

const COMMON_NAME: [u8; 5] = [0x06, 0x03, 0x55, 0x04, 0x03];
const HANDSHAKE_TIME: Duration = Duration::from_secs(10);

pub type Stream = StreamOwned<ClientConnection, TcpStream>;

pub fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug)]
struct Remembered {
    known: Option<String>,
    seen: Mutex<Option<Vec<u8>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Remembered {
    fn verify_server_cert(&self, own: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(own.to_vec());
        match &self.known {
            Some(known) if *known != hexadecimal(&Sha256::digest(own)) => Err(Error::General("another certificate".to_owned())),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], own: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, own, signed, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], own: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, own, signed, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

pub struct OwnCertificate {
    pub certificate: String,
    pub key: String,
}

pub struct Certificate(Vec<u8>);

impl Certificate {
    pub fn fingerprint(&self) -> String {
        hexadecimal(&Sha256::digest(&self.0))
    }

    pub fn name(&self) -> Option<String> {
        let last = self.0.windows(COMMON_NAME.len()).rposition(|part| part == COMMON_NAME)?;
        let rest = self.0.get(last + COMMON_NAME.len()..)?;
        let (kind, length) = (*rest.first()?, usize::from(*rest.get(1)?));
        let text = rest.get(2..2 + length).filter(|_| matches!(kind, 0x0C | 0x13) && length < 0x80)?;
        String::from_utf8(text.to_vec()).ok()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    WantsCertificate,
    Changed,
    Refused,
    Lost,
}

impl From<Failure> for Reason {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::WantsCertificate => Self::NeedsVendorCertificate,
            Failure::Changed => Self::CertificateChanged,
            Failure::Refused => Self::SecureConnection,
            Failure::Lost => Self::NoAnswer,
        }
    }
}

pub fn is_asking_for_certificate(error: &io::Error) -> bool {
    use AlertDescription::{AccessDenied, BadCertificate, CertificateRequired, CertificateUnknown, HandshakeFailure, UnknownCA};
    let inner = error.get_ref().and_then(|error| error.downcast_ref::<Error>());
    matches!(inner, Some(Error::AlertReceived(BadCertificate | CertificateRequired | CertificateUnknown | HandshakeFailure | UnknownCA | AccessDenied)))
}

#[expect(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn connect(socket: TcpStream, known: Option<&str>, own: Option<&OwnCertificate>) -> Result<(Stream, Certificate), Failure> {
    let provider = provider();
    let remembered = Arc::new(Remembered { known: known.map(str::to_owned), seen: Mutex::default(), provider: Arc::clone(&provider) });
    let builder = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(|_| Failure::Refused)?;
    let builder = builder.dangerous().with_custom_certificate_verifier(Arc::clone(&remembered) as _);
    let config = match own {
        None => builder.with_no_client_auth(),
        Some(own) => {
            let chain: Vec<_> = CertificateDer::pem_slice_iter(own.certificate.as_bytes()).collect::<Result<_, _>>().map_err(|_| Failure::Refused)?;
            let key = PrivateKeyDer::from_pem_slice(own.key.as_bytes()).map_err(|_| Failure::Refused)?;
            builder.with_client_auth_cert(chain, key).map_err(|_| Failure::Refused)?
        }
    };
    let address = socket.peer_addr().map_err(|_| Failure::Lost)?.ip();
    let mut connection = ClientConnection::new(Arc::new(config), ServerName::IpAddress(IpAddr::from(address))).map_err(|_| Failure::Refused)?;
    let mut socket = socket;
    let limits = socket.set_read_timeout(Some(HANDSHAKE_TIME)).and_then(|()| socket.set_write_timeout(Some(HANDSHAKE_TIME)));
    limits.map_err(|_| Failure::Lost)?;
    while connection.is_handshaking() {
        if let Err(error) = connection.complete_io(&mut socket) {
            let inner = error.get_ref().and_then(|error| error.downcast_ref::<Error>());
            return Err(match inner {
                _ if is_asking_for_certificate(&error) => Failure::WantsCertificate,
                Some(Error::General(_)) => Failure::Changed,
                Some(_) => Failure::Refused,
                None => Failure::Lost,
            });
        }
    }
    let seen = remembered.seen.lock().unwrap_or_else(PoisonError::into_inner).take().ok_or(Failure::Refused)?;
    Ok((StreamOwned::new(connection, socket), Certificate(seen)))
}

pub fn finish(mut stream: Stream) {
    stream.conn.send_close_notify();
    let _ = stream.flush();
    let _ = stream.sock.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.read(&mut [0; 64]);
}
