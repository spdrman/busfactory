use crate::api::SubmitResponse;
use crate::client::DepotClient;
use crate::request::PassengerRequest;
use crate::{DepotError, ErrorCode};

pub const OLDER_COORDINATOR: &str = "this fleet's coordinator is older than this client and cannot place --platform any as one passenger; update the coordinator, or pin --platform amd64 or arm64";

pub async fn submit_portable(
    client: &dyn DepotClient,
    request: &PassengerRequest,
    fall_back: bool,
    git_repo: Option<&str>,
) -> Result<(SubmitResponse, Option<String>), DepotError> {
    match client.submit_for_repo(request, git_repo).await {
        Err(e)
            if fall_back
                && !request.alternatives.is_empty()
                && e.code == ErrorCode::InvalidArgument
                && e.message == OLDER_COORDINATOR =>
        {
            let own = PassengerRequest {
                alternatives: Vec::new(),
                ..request.clone()
            };
            let reply = client.submit_for_repo(&own, git_repo).await?;
            let note = format!(
                "this fleet's coordinator is older than this client, so the job runs on {} buses only; update the coordinator to let jobs run on either",
                own.platform.arch.as_str()
            );
            Ok((reply, Some(note)))
        }
        other => other.map(|reply| (reply, None)),
    }
}
