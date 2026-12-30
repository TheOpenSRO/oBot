//! A client of the API.

use tonic::metadata::{Ascii, MetadataValue};
use tonic::service::interceptor::InterceptedService;
use tonic::service::Interceptor;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic::{Request, Status};

use crate::pb::bot_client::BotClient;
use crate::Token;

/// Puts the token on every call.
#[derive(Clone)]
pub struct Bearer(MetadataValue<Ascii>);

// The error is tonic's, and its size is tonic's.
#[allow(clippy::result_large_err)]
impl Interceptor for Bearer {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        request
            .metadata_mut()
            .insert("authorization", self.0.clone());
        Ok(request)
    }
}

/// A client that carries the token on every call.
pub type Client = BotClient<InterceptedService<Channel, Bearer>>;

/// The token as the header value every call carries.
fn bearer(token: &Token) -> Result<Bearer, String> {
    let mut value: MetadataValue<Ascii> = token
        .header()
        .parse()
        .map_err(|_| "the API token cannot be sent".to_owned())?;
    value.set_sensitive(true);
    Ok(Bearer(value))
}

/// Connects to a bot's API at `addr`, a host and a port. The connection is
/// not encrypted: for the same machine, or use [`connect_tls`].
pub async fn connect(addr: &str, token: &Token) -> Result<Client, String> {
    let endpoint = Endpoint::from_shared(format!("http://{addr}"))
        .map_err(|_| format!("'{addr}' is not an address"))?;
    let channel = endpoint
        .connect()
        .await
        .map_err(|_| format!("the API at {addr} could not be reached"))?;
    Ok(BotClient::with_interceptor(channel, bearer(token)?))
}

/// Connects to a bot's API over TLS at `addr`, a host and a port. The
/// certificate authority in `ca` (PEM) is what the server's certificate is
/// trusted through. `domain`, when given, is the name the certificate is
/// checked for instead of the address's host.
pub async fn connect_tls(
    addr: &str,
    token: &Token,
    ca: &[u8],
    domain: Option<&str>,
) -> Result<Client, String> {
    let mut tls = ClientTlsConfig::new().ca_certificate(Certificate::from_pem(ca));
    if let Some(domain) = domain {
        tls = tls.domain_name(domain);
    }
    let endpoint = Endpoint::from_shared(format!("https://{addr}"))
        .map_err(|_| format!("'{addr}' is not an address"))?
        .tls_config(tls)
        .map_err(|e| format!("the TLS configuration could not be built: {e}"))?;
    let channel = endpoint
        .connect()
        .await
        .map_err(|_| format!("the API at {addr} could not be reached"))?;
    Ok(BotClient::with_interceptor(channel, bearer(token)?))
}
