//! A client of the API.

use tonic::metadata::{Ascii, MetadataValue};
use tonic::service::interceptor::InterceptedService;
use tonic::service::Interceptor;
use tonic::transport::{Channel, Endpoint};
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

/// Connects to a bot's API at `addr`, a host and a port. The connection is
/// not encrypted: TLS is not built yet, so this is for the same machine.
pub async fn connect(addr: &str, token: &Token) -> Result<Client, String> {
    let endpoint = Endpoint::from_shared(format!("http://{addr}"))
        .map_err(|_| format!("'{addr}' is not an address"))?;
    let channel = endpoint
        .connect()
        .await
        .map_err(|_| format!("the API at {addr} could not be reached"))?;
    let mut value: MetadataValue<Ascii> = token
        .header()
        .parse()
        .map_err(|_| "the API token cannot be sent".to_owned())?;
    value.set_sensitive(true);
    Ok(BotClient::with_interceptor(channel, Bearer(value)))
}
