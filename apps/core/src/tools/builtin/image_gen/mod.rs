use super::{
    antigravity,
    filesystem::{Paths, same_directory},
    native,
    question::Question,
    session_action::output,
};
use crate::{
    exec,
    platform::filesystem::mutation,
    resources::{attachment_store, auth, credential, model},
    session::store::Service,
    tools::{
        context::{Context, Progress, policy::LeafPolicy},
        policy::forms::Forms,
        registry::{Failure, Tool, ToolFuture},
    },
};
use futures_util::FutureExt;
use input::{Background, Operation, Provider, Request, Role, decode, inspect, select};
use std::{path::Path, sync::Arc};
use ycoding_ai::{
    codex_images, image,
    llm::{ToolDefinition, ToolOutput},
    route::Executor,
};
use ycoding_schema::{
    JsonValue, ObjectEncoder,
    llm::{ToolContent, ToolTextContent},
    prompt::FileAttachment,
    session,
};

mod chatgpt;
mod files;
#[cfg(test)]
mod files_tests;
pub(super) mod input;
mod reporting;
#[cfg(test)]
mod tests;

pub struct ImageGen {
    pub paths: Arc<Paths>,
    pub files: Arc<mutation::Service>,
    pub attachments: Arc<attachment_store::Store>,
    pub sessions: Service,
    pub policy: Arc<LeafPolicy>,
    pub forms: Forms,
    pub models: Arc<model::Resolver>,
    pub credentials: credential::Service,
    pub auth: auth::Preparation,
    pub executor: Arc<Executor>,
    pub antigravity: antigravity::CatalogSource,
}

struct Owner {
    location: ycoding_schema::location::Ref,
    model: Option<ycoding_schema::model::Ref>,
    gpt: Option<credential::Info>,
    nano: bool,
}

impl Tool for ImageGen {
    fn definition(&self, name: &str) -> ToolDefinition {
        native::definition(name, include_str!("../image_gen.tool.json"))
    }
    fn permission(&self) -> Option<&str> {
        Some("image_gen")
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let request = decode(&input)?;
            if context.assistant().is_none() || context.invocation_id().is_empty() {
                return Err(Failure::message(
                    "Image operations require a Session tool call",
                ));
            }
            let owner = self
                .owner(&context, request.operation != Operation::Save)
                .await?;
            if request.operation == Operation::Save {
                let _guard = self.authorize(&context, "save").await?;
                let (images, _) = self.sources(&context, &request).await?;
                self.check(&context, &owner, None).await?;
                let ([image::Input::Bytes { data, .. }], Some(path)) =
                    (images.as_slice(), request.save_path.as_deref())
                else {
                    return Err(Failure::message(
                        "Save needs one managed target and a destination",
                    ));
                };
                self.export(&context, path, data).await?;
                return Ok(output(
                    ObjectEncoder::new().field("export", "saved").finish(),
                    "Saved the original image without regenerating it.",
                ));
            }
            let eligible = |provider: Provider| {
                self.policy
                    .permitted(&context, "image_gen", provider.as_str())
            };
            let mut guard = None;
            let (gpt, nano) = if let Some(provider) = request.provider {
                guard = Some(self.authorize(&context, provider.as_str()).await?);
                (owner.gpt.is_some(), owner.nano)
            } else {
                let gpt = eligible(Provider::GptImage).await;
                let nano = request.background.is_none() && eligible(Provider::NanoBanana).await;
                if !gpt && !nano {
                    return Err(Failure::message(
                        "Image generation denied by Session policy",
                    ));
                }
                (gpt && owner.gpt.is_some(), nano && owner.nano)
            };
            let (images, origins) = self.sources(&context, &request).await?;
            let preference = match owner.model.as_ref().and_then(|m| m.provider_id.0.as_str()) {
                Some("openai") => Some(Provider::GptImage),
                Some("antigravity" | "agy" | "google") => Some(Provider::NanoBanana),
                _ => None,
            };
            let provider = match select(&request, &origins, preference, gpt, nano)? {
                Some(provider) => provider,
                None => self.choose(&context).await?,
            };
            let _guard = match guard {
                Some(guard) => guard,
                None => self.authorize(&context, provider.as_str()).await?,
            };
            self.check(&context, &owner, Some(provider)).await?;
            let credentials = if provider == Provider::GptImage {
                let profile = owner.gpt.as_ref().ok_or_else(unavailable)?;
                Some(futures_util::select_biased! {
                    _=context.cancellation.cancelled().fuse()=>return Err(Failure::Cancelled),
                    result=chatgpt::prepare(&self.credentials,&self.auth,profile).fuse()=>result?,
                })
            } else {
                None
            };
            let progress = match provider {
                Provider::GptImage => "Generating with GPT Image · ChatGPT subscription",
                Provider::NanoBanana => {
                    "Generating with Nano Banana · Antigravity CLI subscription"
                }
            };
            context
                .report(Progress {
                    structured: Default::default(),
                    content: vec![ToolContent::Text(ToolTextContent {
                        text: progress.into(),
                    })],
                })
                .await;
            self.check(&context, &owner, Some(provider)).await?;
            let mut report = reporting::Report::begin(&self.sessions, &context, provider).await?;
            let result = async {
                self.check(&context, &owner, Some(provider)).await?;
                let response = self
                    .dispatch(
                        &context,
                        &request,
                        provider,
                        credentials,
                        images,
                        &mut report,
                    )
                    .await?;
                report.returned(response.usage);
                self.check(&context, &owner, Some(provider)).await?;
                let [generated]: [image::Generated; 1] =
                    response.images.try_into().map_err(|_| {
                        report.failed("verification");
                        Failure::message("Expected exactly one final image")
                    })?;
                let asset = verified_original(generated, request.background)
                    .await
                    .inspect_err(|_| report.failed("verification"))?;
                self.check(&context, &owner, Some(provider)).await?;
                report.verified(&asset);
                self.deliver(&context, &owner, provider, &request, asset, &mut report)
                    .await
            }
            .await;
            report.finish(&result);
            result
        })
    }
}

fn unavailable() -> Failure {
    Failure::message(
        "Image subscription unavailable or changed. Check the selected subscription before making a new request.",
    )
}

impl ImageGen {
    async fn authorize(
        &self,
        context: &Context,
        resource: &str,
    ) -> Result<crate::process::guardrails::Reservation, Failure> {
        self.policy
            .assert(
                context,
                "image_gen",
                vec![resource.into()],
                vec![resource.into()],
                None,
            )
            .await?;
        self.policy
            .reserve(context, "image_gen", vec![resource.into()], None)
            .await
    }

    async fn owner(&self, context: &Context, subscriptions: bool) -> Result<Owner, Failure> {
        if context.cancellation.is_cancelled() || !context.is_current().await {
            return Err(Failure::Cancelled);
        }
        let catalog = self.models.catalog();
        let sessions = self.sessions.clone();
        let directory = self.paths.directory.clone();
        let id = context.session_id.clone();
        let credentials = self.credentials.clone();
        let (location, model, gpt) = exec::spawn_read_blocking(move || {
            let entry = sessions.get_cached(&id).ok()??;
            let info = &entry.info;
            if entry.archived
                || entry.removed.is_some()
                || info.scope != session::Scope::Bound
                || !same_directory(
                    &directory,
                    Path::new(info.location.directory.as_lossless().as_str()?),
                )
            {
                return None;
            }
            let gpt = if subscriptions
                && catalog.provider_permitted(&ycoding_schema::provider::Id("openai".into()))
            {
                chatgpt::selected(&credentials, &id, info.model.as_ref())
            } else {
                None
            };
            Some((info.location.clone(), info.model.clone(), gpt))
        })
        .await
        .map_err(|_| Failure::Cancelled)?
        .ok_or(Failure::Cancelled)?;
        #[cfg(unix)]
        let nano = subscriptions
            && self.antigravity.permitted(&self.models.catalog())
            && self.antigravity.image_candidate().await;
        #[cfg(not(unix))]
        let nano = false;
        Ok(Owner {
            location,
            model,
            gpt,
            nano,
        })
    }

    async fn check(
        &self,
        context: &Context,
        owner: &Owner,
        provider: Option<Provider>,
    ) -> Result<(), Failure> {
        let current = self.owner(context, provider.is_some()).await?;
        if current.location != owner.location
            || current.model != owner.model
            || context.cancellation.is_cancelled()
            || !context.is_current().await
        {
            return Err(Failure::Cancelled);
        }
        let resource = provider.map(Provider::as_str).unwrap_or("save");
        if !self.policy.permitted(context, "image_gen", resource).await {
            return Err(Failure::message("Image operation denied by Session policy"));
        }
        let valid = match provider {
            None => true,
            Some(Provider::GptImage) => owner
                .gpt
                .as_ref()
                .zip(current.gpt.as_ref())
                .is_some_and(|(before, now)| chatgpt::same_account(before, now)),
            Some(Provider::NanoBanana) => owner.nano && current.nano,
        };
        valid.then_some(()).ok_or_else(unavailable)
    }

    async fn choose(&self, context: &Context) -> Result<Provider, Failure> {
        let question = Question {
            forms: self.forms.clone(),
            policy: self.policy.clone(),
        };
        let input=ycoding_schema::parse_json(r#"{"questions":[{"header":"Image provider","question":"Which subscription should receive this brief and the selected images?","options":[{"label":"GPT Image","description":"Use the selected ChatGPT subscription."},{"label":"Nano Banana","description":"Use the signed-in Antigravity CLI subscription."}],"custom":false}]}"#).expect("image provider choice");
        let answer = question.settle(input, context.clone()).await?;
        let result = native::to_serde(&answer.structured)?;
        match result["answers"][0].as_array().map(Vec::as_slice) {
            Some([value]) if value == "GPT Image" => Ok(Provider::GptImage),
            Some([value]) if value == "Nano Banana" => Ok(Provider::NanoBanana),
            _ => Err(Failure::message(
                "No image provider selected. No request was sent; do not repeat a deferred choice.",
            )),
        }
    }

    async fn dispatch(
        &self,
        context: &Context,
        request: &Request,
        provider: Provider,
        credentials: Option<(ycoding_ai::auth::Credential, String)>,
        images: Vec<image::Input>,
        report: &mut reporting::Report,
    ) -> Result<image::Response, Failure> {
        match provider {
            Provider::GptImage => {
                let (credential, account_id) = credentials.ok_or_else(unavailable)?;
                let turn_id = context
                    .assistant()
                    .and_then(|src| src.message_id.as_lossless().as_str())
                    .ok_or(Failure::Cancelled)?
                    .to_owned();
                let generation = codex_images::Request {
                    credential,
                    account_id,
                    turn_id,
                    images,
                    prompt: request.prompt.clone(),
                    transparent: request.background == Some(Background::Transparent),
                };
                let send = async {
                    report.dispatch(request.operation);
                    generation.generate(&self.executor).await.map_err(|error| {
                        report.failed(error.code());
                        Failure::message(format!(
                            "GPT Image ({}): {error}. Do not retry an uncertain dispatch.",
                            error.code()
                        ))
                    })
                };
                futures_util::select_biased! {
                    _=context.cancellation.cancelled().fuse()=>Err(Failure::Cancelled),
                    response=send.fuse()=>response,
                }
            }
            #[cfg(unix)]
            Provider::NanoBanana => {
                use crate::resources::acp::images as acp;
                let generation = acp::Request {
                    prompt: request.prompt.clone(),
                    images,
                    target: request
                        .references
                        .iter()
                        .position(|source| source.role == Role::Target),
                };
                if context.cancellation.is_cancelled() {
                    return Err(Failure::Cancelled);
                }
                acp::generate(&self.antigravity, &self.policy, context, generation, report.on_dispatch(request.operation))
                    .await
                    .map_err(|err| {
                        report.failed(err.code());
                        match err {
                            acp::Error::Cancelled => Failure::Cancelled,
                            _ => Failure::message(format!(
                                "Nano Banana via Antigravity CLI: {}. No verified image. Do not repeat an uncertain dispatch.",
                                err.code()
                            )),
                        }
                    })
            }
            #[cfg(not(unix))]
            Provider::NanoBanana => Err(unavailable()),
        }
    }

    async fn deliver(
        &self,
        context: &Context,
        owner: &Owner,
        provider: Provider,
        request: &Request,
        asset: Original,
        report: &mut reporting::Report,
    ) -> Result<ToolOutput, Failure> {
        let attachments = self.attachments.clone();
        let stop = context.cancellation.clone();
        let (asset, content, _lease) = exec::spawn_blocking(move || {
            let storage = |_| {
                Failure::message(
                    "Unable to store the generated original. Do not regenerate automatically.",
                )
            };
            let lease = attachments.admission_lease().map_err(storage)?;
            if stop.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let content = attachments.import(&asset.bytes).map_err(storage)?;
            Ok::<_, Failure>((asset, content, lease))
        })
        .await
        .map_err(|_| Failure::message("Image storage interrupted"))??;
        let uri = attachment_store::managed_uri(&content);
        let picture = asset.picture;
        let extension = match picture.mime {
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            _ => "png",
        };
        let name = format!(
            "{}-{}.{}",
            provider.as_str(),
            &content.digest.0.as_str().ok_or_else(unavailable)?[..12],
            extension
        );
        let file = FileAttachment {
            content,
            mime: picture.mime.into(),
            name: Some(name.clone().into()),
            description: None,
            mention: None,
        };
        self.check(context, owner, Some(provider))
            .await
            .inspect_err(|_| report.failed("access"))?;
        let export = if let Some(path) = &request.save_path {
            Some(match self.export(context, path, &asset.bytes).await {
                Ok(()) => "saved",
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(_) => "failed",
            })
        } else {
            None
        };
        self.check(context, owner, Some(provider))
            .await
            .inspect_err(|_| report.failed("access"))?;
        let image = ObjectEncoder::new()
            .field("uri", uri.as_str())
            .field("file", &file)
            .field("width", &(picture.width as f64))
            .field("height", &(picture.height as f64))
            .field("transparent", &picture.transparent)
            .field("provider", provider.as_str())
            .field("operation", request.operation.as_str())
            .finish();
        let mut receipt = ObjectEncoder::new().field("image", &image);
        if let Some(status) = export {
            receipt = receipt.field("export", status);
        }
        let saved = match export {
            Some("failed") => {
                " Export failed. Use save with this attachmentURI and a new path; do not regenerate."
            }
            Some(_) => " Original saved.",
            None => "",
        };
        Ok(output(
            receipt.finish(),
            format!(
                "{name} · {} × {} · {} · transparent: {} · attachmentURI: {uri}.{saved}",
                picture.width, picture.height, picture.mime, picture.transparent
            ),
        ))
    }
}

struct Original {
    bytes: Vec<u8>,
    picture: input::Picture,
}

async fn verified_original(
    generated: image::Generated,
    background: Option<Background>,
) -> Result<Original, Failure> {
    let image::Data::Bytes(bytes) = generated.data else {
        return Err(Failure::message("Expected original image bytes"));
    };
    exec::spawn_blocking(move || {
        let declared = generated
            .media_type
            .as_str()
            .ok_or_else(|| Failure::message("Image type unavailable"))?;
        let picture = inspect(
            &bytes,
            Some(declared),
            background == Some(Background::Transparent),
        )?;
        if background == Some(Background::Opaque) && picture.transparent {
            return Err(Failure::message(
                "The image does not have the requested opaque background",
            ));
        }
        Ok(Original { bytes, picture })
    })
    .await
    .map_err(|_| Failure::message("Image verification interrupted"))?
}
