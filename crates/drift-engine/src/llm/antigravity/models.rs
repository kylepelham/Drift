//! The Gemini models a signed-in account's Antigravity offers, from its live model list. The list is fetched in the
//! background, kept on disk so it survives a restart, and shown in the catalog as `antigravity-<id>` models.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::wire::{LEVELS, PREFIX};
use crate::llm::Credential;
use crate::llm::catalog::{Limit, Model, PromptFamily, ProviderInfo, Reasoning, ToolProfile, Variant};

/// A fetched list is trusted this long.
const TTL_MS: i64 = 60 * 60 * 1000;
const FILE: &str = "antigravity-models-2.json";

/// What the list says about one model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Offered {
    pub id: String,
    pub name: String,
    /// Its thinking levels, lowest first; empty when its id names none.
    pub levels: Vec<String>,
    pub context: u64,
    pub output: u64,
    pub images: bool,
    pub thinking: bool,
    /// Each of its backend ids (`gemini-4-neon-high`) as the list describes it.
    #[serde(default)]
    pub backends: BTreeMap<String, Backend>,
}

/// What the list says about one backend id: the enum Antigravity labels its requests with, the thinking level it asks
/// for (`3` is `HIGH`) and its output limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Backend {
    pub model_enum: String,
    pub thinking: Option<u64>,
    pub output: u64,
}

/// Each backend id's details from the last list, for the requests that name one.
static BACKENDS: RwLock<BTreeMap<String, Backend>> = RwLock::new(BTreeMap::new());

pub(super) fn backend(id: &str) -> Option<Backend> {
    BACKENDS.read().unwrap().get(id).cloned()
}

fn remember(listed: &Listed) {
    let mut known = BACKENDS.write().unwrap();
    for offer in &listed.models {
        known.extend(offer.backends.clone());
    }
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
        let listed: Option<Listed> = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(listed) = &listed {
            remember(listed);
        }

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
    pub(crate) async fn refresh(&self, credential: &Credential, force: bool) -> bool {
        self.refresh_at(&super::client(), super::ENDPOINT, credential, force)
            .await
    }

    pub(super) async fn refresh_at(
        &self,
        client: &super::go_http::Client,
        base: &str,
        credential: &Credential,
        force: bool,
    ) -> bool {
        if !matches!(credential, Credential::OAuth { .. }) {
            return false;
        }
        let _held = self.refreshing.lock().await;
        let now = crate::id::now_ms();
        // A list kept before backend details were read is fetched again at once.
        let fresh = |listed: &Listed| {
            now - listed.fetched_at < TTL_MS && listed.models.iter().all(|offer| !offer.backends.is_empty())
        };
        if !force && self.listed.read().unwrap().as_ref().is_some_and(fresh) {
            return false;
        }

        let Some(answer) = super::available_models_at(client, base, credential).await else {
            return false;
        };
        let listed = Listed {
            fetched_at: now,
            models: offered(&answer),
        };

        let _ = std::fs::write(&self.path, serde_json::to_vec(&listed).unwrap());
        remember(&listed);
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

/// The Gemini chat models of a `fetchAvailableModels` answer as Antigravity's own picker groups them: one per model,
/// its thinking levels (`gemini-4-neon-high`, `-xhigh`) as variants, in the picker's order.
pub(super) fn offered(answer: &Value) -> Vec<Offered> {
    let mut offers: Vec<Offered> = Vec::new();
    for id in picker(answer) {
        let entry = &answer["models"][id];
        if !chat_model(id, entry) {
            continue;
        }
        let (base, level) = split_level(id);
        let level = level.map(str::to_string);
        let backend = Backend {
            model_enum: entry["model"].as_str().unwrap_or_default().into(),
            thinking: entry["thinkingLevel"].as_u64(),
            output: entry["maxOutputTokens"].as_u64().unwrap_or(65_536),
        };
        match offers.iter_mut().find(|offer| offer.id == base) {
            Some(offer) => {
                offer.levels.extend(level);
                offer.backends.insert(id.into(), backend);
            }
            None => offers.push(Offered {
                id: base.into(),
                name: group_name(answer, base, entry, level.is_some()),
                levels: level.into_iter().collect(),
                context: entry["maxTokens"].as_u64().unwrap_or(1_048_576),
                output: entry["maxOutputTokens"].as_u64().unwrap_or(65_536),
                images: entry["supportsImages"] != false,
                thinking: entry["supportsThinking"] == true,
                backends: BTreeMap::from([(id.to_string(), backend)]),
            }),
        }
    }
    for offer in &mut offers {
        offer
            .levels
            .sort_by_key(|level| LEVELS.iter().position(|known| known == level));
    }

    offers
}

/// The ids Antigravity's model picker lists, else every model the answer names.
fn picker(answer: &Value) -> Vec<&str> {
    let sorted: Vec<&str> = answer["agentModelSorts"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|sort| sort["groups"].as_array().into_iter().flatten())
        .flat_map(|group| group["modelIds"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    if !sorted.is_empty() {
        return sorted;
    }

    answer["models"]
        .as_object()
        .into_iter()
        .flat_map(|models| models.keys())
        .map(String::as_str)
        .collect()
}

/// `gemini-4-neon-xhigh` is `gemini-4-neon` at `xhigh`.
fn split_level(id: &str) -> (&str, Option<&'static str>) {
    LEVELS
        .into_iter()
        .find_map(|level| Some((id.strip_suffix(level)?.strip_suffix('-')?, Some(level))))
        .unwrap_or((id, None))
}

/// The group's own name, else the entry's without its ` (High)`.
fn group_name(answer: &Value, base: &str, entry: &Value, leveled: bool) -> String {
    if let Some(name) = answer["groupedModels"][base]["displayName"].as_str() {
        return name.into();
    }
    let name = entry["displayName"].as_str().unwrap_or(base);
    let plain = name.rsplit_once(" (").map(|(plain, _)| plain).filter(|_| leveled);

    plain.unwrap_or(name).into()
}

/// Gemini models only: Claude and GPT-OSS through Antigravity take another request shape, and image models,
/// tier routers, orchestrators and disabled entries are not chat models.
fn chat_model(id: &str, entry: &Value) -> bool {
    entry.is_object()
        && id.starts_with("gemini-")
        && !["image", "tiered", "orchestrator"].iter().any(|word| id.contains(word))
        && entry["disabled"] != true
        && entry["selectable"] != false
}

/// The catalog entry for an offered model: prices and family from the Gemini model it is, the rest from the list.
fn model(offer: &Offered, known: &BTreeMap<String, Model>) -> Model {
    let like = known.get(&offer.id);
    let variants = offer.levels.iter().map(|level| Variant {
        name: level.clone(),
        reasoning: Reasoning::Effort { level: level.clone() },
    });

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
        variants: variants.collect(),
        mode: None,
        effort_updates: false,
        claude: Default::default(),
        tool_search: false,
    }
}
