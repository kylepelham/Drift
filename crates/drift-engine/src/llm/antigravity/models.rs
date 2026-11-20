//! The Gemini models a signed-in account's Antigravity offers, from its live model list. The list is fetched in the
//! background, kept on disk so it survives a restart, and shown in the catalog as `antigravity-<id>` models.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::wire::PREFIX;
use crate::llm::Credential;
use crate::llm::catalog::{Limit, Model, PromptFamily, ProviderInfo, ToolProfile};

/// A fetched list is trusted this long.
const TTL_MS: i64 = 60 * 60 * 1000;
const FILE: &str = "antigravity-models.json";

/// What the list says about one model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Offered {
    pub id: String,
    pub name: String,
    pub context: u64,
    pub output: u64,
    pub images: bool,
    pub thinking: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Listed {
    fetched_at: i64,
    models: Vec<Offered>,
}

pub(crate) struct Inventory {
    path: PathBuf,
    listed: RwLock<Option<Listed>>,
    /// Only one fetch at a time; the others wait and use its result.
    refreshing: tokio::sync::Mutex<()>,
}

impl Inventory {
    /// The list last saved in `data_dir`, if any.
    pub(crate) fn new(data_dir: &Path) -> Self {
        let path = data_dir.join(FILE);
        let listed = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());

        Self {
            path,
            listed: RwLock::new(listed),
            refreshing: Default::default(),
        }
    }

    /// Forgets the list; true when the catalog showed any of it.
    pub(crate) fn clear(&self) -> bool {
        let _ = std::fs::remove_file(&self.path);

        self.listed
            .write()
            .unwrap()
            .take()
            .is_some_and(|listed| !listed.models.is_empty())
    }

    /// Fetches the list with this sign-in unless a current one is kept (`force` fetches anyway); true when it changed.
    pub(crate) async fn refresh(&self, client: &reqwest::Client, credential: &Credential, force: bool) -> bool {
        self.refresh_at(client, super::ENDPOINT, credential, force).await
    }

    pub(super) async fn refresh_at(
        &self,
        client: &reqwest::Client,
        base: &str,
        credential: &Credential,
        force: bool,
    ) -> bool {
        let Credential::OAuth { access, account, .. } = credential else {
            return false;
        };
        let _held = self.refreshing.lock().await;
        let now = crate::id::now_ms();
        let fresh = |listed: &Listed| now - listed.fetched_at < TTL_MS;
        if !force && self.listed.read().unwrap().as_ref().is_some_and(fresh) {
            return false;
        }

        let project = account.as_deref().unwrap_or(super::FALLBACK_PROJECT);
        let body = json!({ "project": project });
        let Some(answer) = super::Caller::new(client, base, access)
            .call("fetchAvailableModels", &body, false)
            .await
        else {
            return false;
        };
        let listed = Listed {
            fetched_at: now,
            models: offered(&answer),
        };

        let _ = std::fs::write(&self.path, serde_json::to_vec(&listed).unwrap());
        let mut kept = self.listed.write().unwrap();
        let changed = kept.as_ref().is_none_or(|kept| kept.models != listed.models);
        *kept = Some(listed);

        changed
    }

    /// Adds the listed models to Google's; `alone` drops Google's own, which a sign-in cannot run.
    pub(crate) fn apply(&self, provider: &mut ProviderInfo, alone: bool) {
        let listed = self.listed.read().unwrap();
        let Some(listed) = listed.as_ref().filter(|listed| !listed.models.is_empty()) else {
            return;
        };

        let models: Vec<Model> = listed
            .models
            .iter()
            .map(|offer| model(offer, &provider.models))
            .collect();
        if alone {
            provider.models.clear();
        }
        provider
            .models
            .extend(models.into_iter().map(|model| (model.id.clone(), model)));
    }
}

/// The selectable Gemini chat models of a `fetchAvailableModels` answer, as Antigravity's own picker lists them.
pub(super) fn offered(answer: &Value) -> Vec<Offered> {
    let sorted = answer["agentModelSorts"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|sort| sort["groups"].as_array().into_iter().flatten())
        .flat_map(|group| group["modelIds"].as_array().into_iter().flatten());
    let visible: HashSet<&str> = sorted.filter_map(Value::as_str).collect();
    let tiered = answer["tieredModelIds"]
        .as_object()
        .into_iter()
        .flat_map(|tiers| tiers.values())
        .flat_map(|ids| ids.as_array().cloned().unwrap_or_else(|| vec![ids.clone()]));
    let selectable: HashSet<String> = visible
        .iter()
        .map(ToString::to_string)
        .chain(tiered.filter_map(|id| id.as_str().map(str::to_string)))
        .collect();

    let models = answer["models"].as_object().into_iter().flatten();
    models
        .filter(|(id, entry)| chat_model(id, entry) && (visible.is_empty() || selectable.contains(*id)))
        .map(|(id, entry)| Offered {
            id: id.clone(),
            name: format!("{} (Antigravity)", entry["displayName"].as_str().unwrap_or(id)),
            context: entry["maxTokens"].as_u64().unwrap_or(1_048_576),
            output: entry["maxOutputTokens"].as_u64().unwrap_or(65_536),
            images: entry["supportsImages"] != false,
            thinking: entry["supportsThinking"] == true,
        })
        .collect()
}

/// Gemini models only: Claude and GPT-OSS through Antigravity take another request shape, and image models,
/// tier routers and disabled entries are not chat models.
fn chat_model(id: &str, entry: &Value) -> bool {
    id.starts_with("gemini-")
        && !id.contains("image")
        && !id.ends_with("-disabled")
        && !id.ends_with("-tiered")
        && entry["disabled"] != true
        && entry["selectable"] != false
}

/// The catalog entry for an offered model: prices and family from the Gemini model it is, the rest from the list.
fn model(offer: &Offered, known: &BTreeMap<String, Model>) -> Model {
    let base = ["-minimal", "-low", "-medium", "-high"]
        .iter()
        .find_map(|tier| offer.id.strip_suffix(tier))
        .unwrap_or(&offer.id);
    let like = known.get(&offer.id).or_else(|| known.get(base));

    Model {
        id: format!("{PREFIX}{}", offer.id),
        name: offer.name.clone(),
        family: like.map_or_else(|| "gemini".into(), |like| like.family.clone()),
        reasoning: offer.thinking,
        attachment: offer.images,
        pdf: offer.images,
        temperature: true,
        release_date: like.map(|like| like.release_date.clone()).unwrap_or_default(),
        limit: Limit {
            context: offer.context,
            output: offer.output,
            input: 0,
            compact: 0,
        },
        cost: like.map(|like| like.cost.clone()).unwrap_or_default(),
        profile: ToolProfile::Edit,
        prompt: PromptFamily::Gemini,
        variants: Vec::new(),
        mode: None,
        effort_updates: false,
        claude: Default::default(),
        tool_search: false,
    }
}
