//! What travels between two PCs: JSON messages with their length in front, inside TLS 1.3.

use std::io::{self, Read, Write};
use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::Resumption;
use rustls::crypto::aws_lc_rs::{default_provider, sign::any_eddsa_type};
use rustls::crypto::{verify_tls13_signature_with_raw_key, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::{AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage};
use rustls::sign::CertifiedKey;
use rustls::version::TLS13;
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, PeerIncompatible, ServerConfig, SignatureScheme};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::code::name_of;

/// Longest message before the other PC has shown the code, for one call, and for one answer.
pub const HELLO_SIZE: usize = 4 << 10;
pub const CALL_SIZE: usize = 8 << 20;
pub const ANSWER_SIZE: usize = 256 << 20;

/// The first message. All versions must be able to read it, so that a PC with a different version is told so.
#[derive(Serialize, Deserialize)]
pub struct Hello {
    pub version: String,
    pub pass: [u8; 5],
    pub pc: String,
    /// To carry on after the connection broke.
    pub session: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub enum Welcome {
    /// `fresh`: a new session, in which nobody is signed in. `also`: other addresses of the main PC.
    In { session: String, fresh: bool, pc: String, also: Vec<String> },
    No(String),
}

#[derive(Serialize, Deserialize)]
pub struct Ask {
    /// The same number again means the same request again, not a new one.
    pub id: u64,
    pub cmd: String,
    pub args: Value,
}

#[derive(Serialize, Deserialize)]
pub struct Answer {
    pub result: Result<Value, String>,
    pub seen: i64,
}

pub fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    send_bytes(to, &serde_json::to_vec(message)?)
}

pub fn send_bytes(to: &mut impl Write, body: &[u8]) -> io::Result<()> {
    to.write_all(&(body.len() as u32).to_be_bytes())?;
    to.write_all(body)?;
    to.flush()
}

pub fn receive<T: DeserializeOwned>(from: &mut impl Read, most: usize) -> io::Result<T> {
    let mut len = [0; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > most {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; len];
    from.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

/// A new private key for a main PC.
pub fn new_key() -> Vec<u8> {
    Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("Windows supplies random numbers").as_ref().to_vec()
}

/// The main PC's side, which proves that it holds `key`. Also returns the matching public key.
/// There is no certificate, so nothing expires: the connection code already says which key is right.
pub fn main_side(key: &[u8]) -> Result<(Arc<ServerConfig>, Vec<u8>), Error> {
    let key = any_eddsa_type(&PrivatePkcs8KeyDer::from(key))?;
    let public = key.public_key().ok_or(Error::General("this key has no public half".into()))?.to_vec();
    let own = Arc::new(CertifiedKey::new(vec![CertificateDer::from(public.clone())], key));
    let mut tls = ServerConfig::builder_with_provider(Arc::new(default_provider()))
        .with_protocol_versions(&[&TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(own)));
    // Every connection proves the key afresh.
    tls.session_storage = Arc::new(NoServerSessionStorage {});
    tls.send_tls13_tickets = 0;
    Ok((Arc::new(tls), public))
}

/// The other PCs' side, which talks to one main PC only.
pub fn other_side(main_pc: [u8; 10]) -> Result<Arc<ClientConfig>, Error> {
    let provider = Arc::new(default_provider());
    let only = OnlyThisPc { main_pc, algorithms: provider.signature_verification_algorithms };
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .dangerous() // the usual check asks a public authority; ours is stricter
        .with_custom_certificate_verifier(Arc::new(only))
        .with_no_client_auth();
    tls.resumption = Resumption::disabled();
    tls.enable_sni = false;
    Ok(Arc::new(tls))
}

/// Was the connection refused because another machine answered, or the code is wrong?
pub fn is_wrong_pc(e: &io::Error) -> bool {
    let e = e.get_ref().and_then(|e| e.downcast_ref::<Error>());
    matches!(e, Some(Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure)))
}

/// Accepts exactly one key, the one that the connection code names.
#[derive(Debug)]
struct OnlyThisPc {
    main_pc: [u8; 10],
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for OnlyThisPc {
    fn verify_server_cert(&self, key: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        if name_of(key) != self.main_pc {
            return Err(CertificateError::ApplicationVerificationFailure.into());
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        Err(PeerIncompatible::Tls12NotOffered.into())
    }

    /// The other side must also prove that it holds the private half of that key.
    fn verify_tls13_signature(&self, message: &[u8], key: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature_with_raw_key(message, &SubjectPublicKeyInfoDer::from(key.as_ref()), signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
