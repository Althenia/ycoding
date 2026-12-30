use super::oauth::Error;
use crate::{
    exec::{JoinSet, TaskError, TaskHandle, spawn, spawn_local},
    resources::auth::page,
};
use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_util::FutureExt;
use see::sync as watch;
use url::Url;

#[derive(Clone)]
pub(super) struct Issuer {
    pub value: String,
    pub required: bool,
}

pub(crate) struct Callback {
    code: watch::Receiver<Option<Result<String, Error>>>,
    stop: watch::Sender<bool>,
    task: Option<TaskHandle<Result<(), Error>>>,
}
impl Callback {
    pub(super) fn new(
        listener: TcpListener,
        redirect: Url,
        state: String,
        provider: String,
        issuer: Issuer,
    ) -> Self {
        let (code, receiver) = watch::channel(None);
        let (stop, stopping) = watch::channel(false);
        let task = spawn(async move {
            spawn_local(async move {
                enum Step {
                    Stop,
                    Accepted(std::io::Result<(TcpStream, std::net::SocketAddr)>),
                    Completed(Option<Result<Result<(), Error>, TaskError>>),
                }
                let mut requests = JoinSet::new();
                loop {
                    let step = {
                        let mut stop_fut = std::pin::pin!(stopping.changed().fuse());
                        let mut accept_fut = std::pin::pin!(listener.accept().fuse());
                        let mut next_req = std::pin::pin!(
                            async {
                                if requests.is_empty() {
                                    std::future::pending().await
                                } else {
                                    requests.join_next().await
                                }
                            }
                            .fuse()
                        );
                        futures_util::select! {
                            _ = stop_fut => Step::Stop,
                            accepted = accept_fut => Step::Accepted(accepted),
                            completed = next_req => Step::Completed(completed),
                        }
                    };
                    match step {
                        Step::Stop => break,
                        Step::Accepted(accepted) => {
                            let (stream, _) = accepted.map_err(|_| Error::Callback)?;
                            let redirect = redirect.clone();
                            let state = state.clone();
                            let provider = provider.clone();
                            let code = code.clone();
                            let issuer = issuer.clone();
                            requests.spawn_local(async move {
                                serve(stream, redirect, state, provider, code, issuer).await
                            });
                        }
                        Step::Completed(completed) => match completed {
                            Some(Ok(Ok(()))) => (),
                            _ => {
                                settle(&code, Err(Error::Callback));
                                break;
                            }
                        },
                    }
                }
                requests.abort_all();
                while let Some(result) = requests.join_next().await {
                    if result.is_err_and(|error| !error.is_cancelled()) {
                        return Err(Error::Callback);
                    }
                }
                Ok(())
            })
            .await
            .unwrap_or(Err(Error::Callback))
        });
        Self {
            code: receiver,
            stop,
            task: Some(task),
        }
    }
    pub(crate) async fn wait(&mut self) -> Result<String, Error> {
        loop {
            if let Some(result) = self.code.borrow_and_update().clone() {
                return result;
            }
            if self.code.changed().await.is_err() {
                return self
                    .code
                    .borrow_and_update()
                    .clone()
                    .unwrap_or(Err(Error::Callback));
            }
        }
    }
    pub(crate) async fn close(&mut self) -> Result<(), Error> {
        let _ = self.stop.send_replace(true);
        if let Some(task) = self.task.take() {
            task.await.map_err(|_| Error::Callback)??;
        }
        Ok(())
    }
}
impl Drop for Callback {
    fn drop(&mut self) {
        let _ = self.stop.send_replace(true);
        if let Some(task) = &mut self.task {
            task.abort();
        }
    }
}
fn settle(sender: &watch::Sender<Option<Result<String, Error>>>, result: Result<String, Error>) {
    let _ = sender.send_if_modified(|current| {
        if current.is_some() {
            return false;
        }
        *current = Some(result);
        true
    });
}
fn callback_target(request: &[u8], redirect: &Url) -> Option<Url> {
    let mut lines = std::str::from_utf8(request).ok()?.split("\r\n");
    let mut line = lines.next()?.split_ascii_whitespace();
    if line.next()? != "GET" {
        return None;
    }
    let target = line.next()?;
    if !matches!(line.next()?, "HTTP/1.0" | "HTTP/1.1")
        || line.next().is_some()
        || !target.starts_with('/')
        || target.starts_with("//")
        || target.contains(['\\', '#'])
    {
        return None;
    }
    let mut host = None;
    let mut origin = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':')?;
        if name.trim() != name || name.is_empty() {
            return None;
        }
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("host") && host.replace(value).is_some()
            || name.eq_ignore_ascii_case("origin") && origin.replace(value).is_some()
        {
            return None;
        }
    }
    let authority = &redirect[url::Position::BeforeHost..url::Position::AfterPort];
    if !host?.eq_ignore_ascii_case(authority)
        || origin.is_some_and(|value| {
            !value.eq_ignore_ascii_case(&redirect.origin().ascii_serialization())
        })
    {
        return None;
    }
    let callback = redirect.join(target).ok()?;
    (callback.origin() == redirect.origin()).then_some(callback)
}

async fn serve(
    mut stream: TcpStream,
    redirect: Url,
    state: String,
    provider: String,
    code: watch::Sender<Option<Result<String, Error>>>,
    issuer: Issuer,
) -> Result<(), Error> {
    let mut request = Vec::new();
    let mut buffer = Vec::with_capacity(1024);
    while !request.windows(4).any(|part| part == b"\r\n\r\n") {
        buffer.clear();
        let BufResult(res, returned) = stream.read(buffer).await;
        buffer = returned;
        let len = res.map_err(|_| Error::Callback)?;
        if len == 0 || request.len() + len > 16384 {
            return Err(Error::Callback);
        }
        request.extend_from_slice(&buffer[..len]);
    }
    let Some(callback) = callback_target(&request, &redirect) else {
        return stream
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .as_slice(),
            )
            .await
            .0
            .map_err(|_| Error::Callback);
    };
    if callback.path() != redirect.path() {
        return stream
            .write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot found"
                    .as_slice(),
            )
            .await
            .0
            .map_err(|_| Error::Callback);
    }
    let mut params = std::collections::BTreeMap::new();
    for (name, value) in callback.query_pairs() {
        params
            .entry(name)
            .and_modify(|entry| *entry = None)
            .or_insert(Some(value));
    }
    let unique = |name: &str| params.get(name).and_then(Option::as_deref);
    let (result, detail) = if unique("state") != Some(state.as_str()) {
        (
            Err(Error::StateMismatch),
            Some("OAuth state mismatch".into()),
        )
    } else if (issuer.required || params.contains_key("iss"))
        && unique("iss") != Some(issuer.value.as_str())
    {
        (
            Err(Error::IssuerMismatch),
            Some("OAuth issuer mismatch".into()),
        )
    } else if params.contains_key("error")
        || params.contains_key("error_description")
        || params.contains_key("error_uri")
    {
        let error = unique("error_description")
            .filter(|text| !text.is_empty())
            .or_else(|| unique("error").filter(|text| !text.is_empty()))
            .unwrap_or("Authorization denied");
        (Err(Error::Rejected), Some(error.to_owned()))
    } else {
        match unique("code").filter(|value| !value.is_empty()) {
            Some(code) => (Ok(code.to_owned()), None),
            None => (
                Err(Error::CodeRequired),
                Some("Missing authorization code".into()),
            ),
        }
    };
    let (status, body) = match detail {
        Some(detail) => (400, page::error(&detail, Some(&provider))),
        None => (200, page::success(Some(&provider), true)),
    };
    stream
        .write_all(
            format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
        )
        .await
        .0
        .map_err(|_| Error::Callback)?;
    settle(&code, result);
    Ok(())
}
