use crate::api::SubmitResponse;
use crate::client::DepotClient;
use crate::request::PassengerRequest;
use crate::{DepotError, ErrorCode};

pub const OLDER_THAN_CLIENT: &str = "older than this client";

pub async fn submit_portable(
    client: &dyn DepotClient,
    request: &PassengerRequest,
    fall_back: bool,
) -> Result<(SubmitResponse, Option<String>), DepotError> {
    match client.submit(request).await {
        Err(e)
            if fall_back
                && !request.alternatives.is_empty()
                && e.code == ErrorCode::InvalidArgument
                && e.message.contains(OLDER_THAN_CLIENT) =>
        {
            let own = PassengerRequest {
                alternatives: Vec::new(),
                ..request.clone()
            };
            let reply = client.submit(&own).await?;
            let note = format!(
                "this fleet's coordinator is {OLDER_THAN_CLIENT}, so the job runs on {} buses only; update the coordinator to let jobs run on either",
                own.platform.arch.as_str()
            );
            Ok((reply, Some(note)))
        }
        other => other.map(|reply| (reply, None)),
    }
}
