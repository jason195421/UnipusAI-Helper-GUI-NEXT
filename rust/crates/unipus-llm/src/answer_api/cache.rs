//! 官方答案的本地缓存（AnswerCache）。
//!
//! 对应 Python unipus_helper/answer_api.py:590-722。服务端按北京时间每日轮换 k，
//! 缓存只命中当天 k 的条目；写入时只剔除 k 为合法日期且严格早于今天的条目，
//! 避免零点前后把当天的新条目误清。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{FixedOffset, NaiveDate, TimeZone};
use serde_json::{json, Map, Value};

use super::{task_key, CN_TZ_OFFSET_SECS, MAX_CACHE_ENTRIES};

/// 缓存文件结构版本。
pub const CACHE_VERSION: i64 = 1;

/// 一条缓存：某个 (instance, node) 在某天 k 下的答案。
#[derive(Debug, Clone, PartialEq)]
pub struct CacheEntry {
    pub k: String,
    pub publish_version: Option<Value>,
    pub ts: i64,
    pub items: Vec<Value>,
}

/// 落盘缓存。disabled 时所有操作都是空操作。
pub struct AnswerCache {
    path: Option<PathBuf>,
    state: Mutex<()>,
}

impl std::fmt::Debug for AnswerCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnswerCache")
            .field("path", &self.path)
            .finish()
    }
}

impl AnswerCache {
    /// enabled=false 时不读写任何文件（对应 Python 的 cache=None 路径）。
    pub fn new(enabled: bool, path: Option<PathBuf>) -> Self {
        Self {
            path: enabled.then_some(path.unwrap_or_else(default_cache_path)),
            state: Mutex::new(()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.path.is_some()
    }

    /// 读取全部条目；文件不存在、损坏或版本不符都视为空。
    pub fn read_all(&self) -> BTreeMap<String, CacheEntry> {
        let _guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.read_entries()
    }

    /// 命中返回条目：只接受 k 等于 stamp（默认今天）且 items 非空列表的条目。
    pub fn get(
        &self,
        instance: &str,
        node: &str,
        k: Option<&str>,
        moment: Option<f64>,
    ) -> Option<CacheEntry> {
        let stamp = k
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| today_stamp(moment));
        let _guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entries = self.read_entries();
        let entry = entries.get(&task_key(instance, node))?;
        (entry.k == stamp && !entry.items.is_empty()).then(|| entry.clone())
    }

    /// 写入条目；淘汰 k 为合法日期且严格早于今天的旧条目，并按 ts 保留最新 MAX_CACHE_ENTRIES 条。
    pub fn put(
        &self,
        instance: &str,
        node: &str,
        k: &str,
        items: &[Value],
        publish_version: Option<Value>,
        moment: Option<f64>,
    ) {
        if self.path.is_none() {
            return;
        }
        let today = today_stamp(moment);
        let ts = moment.map(|m| m as i64).unwrap_or_else(now_seconds);
        let _guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries = self.read_entries();
        entries.retain(|_, entry| !(is_date_stamp(&entry.k) && entry.k.as_str() < today.as_str()));
        entries.insert(
            task_key(instance, node),
            CacheEntry {
                k: k.to_owned(),
                publish_version,
                ts,
                items: items.to_vec(),
            },
        );
        if entries.len() > MAX_CACHE_ENTRIES {
            let mut keys: Vec<(String, i64)> =
                entries.iter().map(|(k, e)| (k.clone(), e.ts)).collect();
            keys.sort_by(|a, b| a.1.cmp(&b.1));
            let drop_count = entries.len() - MAX_CACHE_ENTRIES;
            for (key, _) in keys.into_iter().take(drop_count) {
                entries.remove(&key);
            }
        }
        self.write_entries(&entries);
    }

    /// 清空缓存；未启用返回 false。
    pub fn clear(&self) -> bool {
        if self.path.is_none() {
            return false;
        }
        let _guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.write_entries(&BTreeMap::new());
        true
    }

    fn read_entries(&self) -> BTreeMap<String, CacheEntry> {
        let Some(path) = &self.path else {
            return BTreeMap::new();
        };
        let Ok(text) = fs::read_to_string(path) else {
            return BTreeMap::new();
        };
        let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else {
            return BTreeMap::new();
        };
        if root.get("version").and_then(Value::as_i64) != Some(CACHE_VERSION) {
            return BTreeMap::new();
        }
        let Some(Value::Object(entries)) = root.get("entries") else {
            return BTreeMap::new();
        };
        entries
            .iter()
            .filter_map(|(key, value)| {
                let entry = value.as_object()?;
                let k = entry.get("k")?.as_str()?.to_owned();
                let ts = entry.get("ts")?.as_i64()?;
                let items = entry.get("items")?.as_array()?.clone();
                let publish_version = entry.get("publish_version").cloned();
                Some((
                    key.clone(),
                    CacheEntry {
                        k,
                        publish_version,
                        ts,
                        items,
                    },
                ))
            })
            .collect()
    }

    /// 同目录临时文件 + rename 原子覆盖；任何失败都静默。
    fn write_entries(&self, entries: &BTreeMap<String, CacheEntry>) {
        let Some(path) = &self.path else { return };
        let Some(dir) = path.parent() else { return };
        let mut root = Map::new();
        root.insert("version".into(), json!(CACHE_VERSION));
        let mut map = Map::new();
        for (key, entry) in entries {
            map.insert(
                key.clone(),
                json!({
                    "k": entry.k,
                    "publish_version": entry.publish_version,
                    "ts": entry.ts,
                    "items": entry.items,
                }),
            );
        }
        root.insert("entries".into(), Value::Object(map));
        let Ok(text) = serde_json::to_string(&Value::Object(root)) else {
            return;
        };
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        if fs::write(&tmp, text).is_err() {
            return;
        }
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// 默认缓存路径：<项目根>/.cache/answer_api.json。
pub fn default_cache_path() -> PathBuf {
    unipus_core::config::project_root()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".cache")
        .join("answer_api.json")
}

/// 当前时刻的 Unix 秒。
pub fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 北京时间（UTC+8）的日期串 YYYYMMDD；moment 为 None 时取当前时间。
pub fn today_stamp(moment: Option<f64>) -> String {
    let ts = moment.unwrap_or_else(|| now_seconds() as f64);
    let offset = FixedOffset::east_opt(CN_TZ_OFFSET_SECS).expect("valid offset");
    let naive = offset
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt| dt.naive_local());
    naive
        .map(|d| d.format("%Y%m%d").to_string())
        .unwrap_or_default()
}

/// 长度 8、全数字且是合法日期。
pub fn is_date_stamp(value: &str) -> bool {
    value.len() == 8
        && value.bytes().all(|b| b.is_ascii_digit())
        && NaiveDate::parse_from_str(value, "%Y%m%d").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn temp_path(tag: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("test-cache-{tag}-{}.json", std::process::id()))
    }

    fn items() -> Vec<Value> {
        vec![json!({"answer": {"children": [{"answers": ["A"]}]}})]
    }

    #[test]
    fn date_stamp_rules() {
        assert!(is_date_stamp("20250101"));
        assert!(!is_date_stamp("20250230"));
        assert!(!is_date_stamp("2025011"));
        assert!(!is_date_stamp("abcdefgh"));
        assert_eq!(today_stamp(Some(0.0)), "19700101");
        // UTC 2024-12-31 15:59:59 = 北京 23:59:59；再过一秒就是 2025-01-01
        assert_eq!(today_stamp(Some(1_735_660_799.0)), "20241231");
        assert_eq!(today_stamp(Some(1_735_660_800.0)), "20250101");
    }

    #[test]
    fn put_then_get_only_hits_same_day() {
        let path = temp_path("hit");
        let cache = AnswerCache::new(true, Some(path.clone()));
        cache.put(
            "course-v2:a",
            "node1",
            "20250101",
            &items(),
            Some(json!(3)),
            Some(1_735_689_600.0),
        );
        assert!(cache
            .get("course-v2:a", "node1", Some("20250101"), None)
            .is_some());
        assert!(
            cache
                .get("course-v2:a", "node1", None, Some(1_735_689_600.0))
                .is_some(),
            "默认按 moment 当天"
        );
        assert!(
            cache
                .get("course-v2:a", "node1", Some("20250102"), None)
                .is_none(),
            "不是当天 k"
        );
        assert!(cache
            .get("course-v2:a", "node2", Some("20250101"), None)
            .is_none());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn put_evicts_only_strictly_older_days() {
        let path = temp_path("evict");
        let cache = AnswerCache::new(true, Some(path.clone()));
        let ts = 1_735_660_800.0; // 2025-01-01 00:00:00 +08:00
        cache.put("i", "old", "20241231", &items(), None, Some(ts));
        cache.put("i", "same", "20250101", &items(), None, Some(ts));
        cache.put("i", "keep", "notadate", &items(), None, Some(ts));
        cache.put("i", "new", "20250101", &items(), None, Some(ts + 10.0));
        let all = cache.read_all();
        assert!(all.contains_key("i|same"));
        assert!(all.contains_key("i|keep"), "非日期 k 不淘汰");
        assert!(all.contains_key("i|new"));
        assert!(!all.contains_key("i|old"), "严格早于今天的 k 淘汰");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn cap_keeps_newest_by_ts() {
        let path = temp_path("cap");
        let cache = AnswerCache::new(true, Some(path.clone()));
        for i in 0..(MAX_CACHE_ENTRIES + 5) {
            cache.put(
                "i",
                &format!("n{i}"),
                "20250101",
                &items(),
                None,
                Some(1000.0 + i as f64),
            );
        }
        let all = cache.read_all();
        assert_eq!(all.len(), MAX_CACHE_ENTRIES);
        assert!(all.contains_key(&format!("i|n{MAX_CACHE_ENTRIES}")));
        assert!(!all.contains_key("i|n0"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn disabled_cache_is_noop_and_corrupt_file_is_empty() {
        let cache = AnswerCache::new(false, None);
        cache.put("i", "n", "20250101", &items(), None, None);
        assert!(cache.get("i", "n", Some("20250101"), None).is_none());
        assert!(!cache.clear());

        let path = temp_path("corrupt");
        fs::write(&path, "not json").unwrap();
        let cache = AnswerCache::new(true, Some(path.clone()));
        assert!(cache.read_all().is_empty());
        assert!(cache.clear());
        assert!(fs::read_to_string(&path).unwrap().contains("\"entries\""));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn default_path_under_project_root() {
        let p = default_cache_path();
        assert!(p.ends_with(Path::new(".cache").join("answer_api.json")));
    }
}
