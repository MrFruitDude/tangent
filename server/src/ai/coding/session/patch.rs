//! A single proposal is validated, tested, then sent to GitHub unchanged.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
    #[serde(default)]
    pub(super) files: BTreeMap<String, String>,
    #[serde(default)]
    create: BTreeMap<String, String>,
    #[serde(default)]
    delete: Vec<String>,
    pub(super) test: String,
    #[serde(default)]
    pub(super) browser: Option<Value>,
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 240
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./@+ ()-".contains(&b))
        && path
            .split('/')
            .all(|p| !p.is_empty() && !p.starts_with(['.', '-']))
        && ![".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|ext| path.to_ascii_lowercase().ends_with(ext))
}

impl Patch {
    fn structural(&self) -> bool {
        !self.create.is_empty() || !self.delete.is_empty()
    }

    pub(super) fn validate(
        &mut self,
        read: &Value,
        listed: &[String],
        pull: Option<&Pull>,
    ) -> JobResult<()> {
        let count = self.files.len() + self.create.len() + self.delete.len();
        if !(1..=12).contains(&count)
            || self.test.trim().is_empty()
            || self.test.len() > 4096
            || !read.as_object().is_some_and(|o| !o.is_empty())
            || (pull.is_some() && self.structural())
        {
            return Err(PATCH);
        }
        let mut paths = BTreeSet::new();
        for path in self
            .files
            .keys()
            .chain(self.create.keys())
            .chain(&self.delete)
        {
            if !valid_path(path) || !paths.insert(path.to_ascii_lowercase()) {
                return Err(PATCH);
            }
        }
        for path in &paths {
            if path
                .match_indices('/')
                .any(|(end, _)| paths.contains(&path[..end]))
            {
                return Err(PATCH);
            }
        }
        let seen = |p: &String| read.get(p).is_some_and(Value::is_string);
        if self.delete.iter().any(|p| !seen(p))
            || self
                .files
                .keys()
                .any(|p| !seen(p) && !pull.is_some_and(|pr| pr.new_test(p)))
            || self
                .create
                .keys()
                .any(|p| listed.iter().any(|f| f.eq_ignore_ascii_case(p)))
            || self
                .files
                .values()
                .chain(self.create.values())
                .any(|s| s.len() > 65536 || s.contains('\0'))
        {
            return Err(PATCH);
        }
        self.files
            .retain(|p, body| read[p].as_str() != Some(body.as_str()));
        if self.files.is_empty() && !self.structural() {
            return Err(PATCH);
        }
        Ok(())
    }

    /// Issue activity is shared with people who may lack repository access.
    pub(super) fn summary(&self) -> String {
        [
            (self.create.len(), "added"),
            (self.files.len(), "modified"),
            (self.delete.len(), "deleted"),
        ]
        .into_iter()
        .filter(|(count, _)| *count != 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" · ")
    }

    pub(super) fn job(&self, tree: &str, action: &str) -> Value {
        let mut job = json!({"action":action,"tree":tree,"edits":self.files});
        // Older runners must reject this job instead of testing just the edits.
        if self.structural() {
            job["action"] = json!(format!("patch_{action}"));
            job["create"] = json!(self.create);
            job["delete"] = json!(self.delete);
        }
        if action == "browser" {
            job["browser"] = json!(self.browser);
        } else {
            job["command"] = json!(self.test);
        }
        job
    }

    pub(super) fn entries(&self) -> Vec<Value> {
        self.files.iter().chain(&self.create)
            .map(|(path,content)| json!({"path":path,"mode":"100644","type":"blob","content":content}))
            .chain(self.delete.iter().map(|path| json!({"path":path,"mode":"100644","type":"blob","sha":null})))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(mut data: Value) -> JobResult<Patch> {
        data["test"] = json!("node test.js");
        let mut patch: Patch = serde_json::from_value(data).map_err(|_| PATCH)?;
        patch.validate(
            &json!({"index.js":"old","obsolete.js":"gone"}),
            &["index.js".into(), "obsolete.js".into(), "other.js".into()],
            None,
        )?;
        Ok(patch)
    }

    #[test]
    fn tests_and_browser_use_the_same_changes_as_the_draft() {
        let p = checked(json!({"files":{"index.js":"new"},"create":{"tests/file.js":""},"delete":["obsolete.js"],"browser":{"port":3000}})).unwrap();
        let test = p.job("tree", "test");
        let browser = p.job("tree", "browser");
        assert_eq!(test["action"], "patch_test");
        assert_eq!(browser["action"], "patch_browser");
        for key in ["edits", "create", "delete"] {
            assert_eq!(test[key], browser[key]);
        }
        assert_eq!(p.summary(), "1 added · 1 modified · 1 deleted");
        let entries = p.entries();
        assert_eq!(entries[0]["content"], "new");
        assert_eq!(entries[1]["content"], "");
        assert_eq!(entries[2].get("sha"), Some(&Value::Null));
        assert!(entries[2].get("content").is_none());
        assert_eq!(
            checked(json!({"delete":["index.js"]})).unwrap().summary(),
            "1 deleted"
        );
        assert_eq!(
            checked(json!({"create":{"new.js":"new"}}))
                .unwrap()
                .summary(),
            "1 added"
        );
    }

    #[test]
    fn invalid_operations_reject_the_whole_patch() {
        for bad in [
            json!({"delete":["other.js"]}),
            json!({"delete":["index.js","index.js"]}),
            json!({"files":{"index.js":"changed"},"delete":["index.js"]}),
            json!({"files":{"index.js":"old"}}),
            json!({"files":{"new.js":"x"}}),
            json!({"create":{"OTHER.js":"x"}}),
            json!({"create":{"a":"x","A/b":"y"}}),
            json!({"create":{"a":"x","A":"y"}}),
            json!({"create":{"src/.env":"x"}}),
            json!({"create":{"../file":"x"}}),
            json!({"create":{"key.PEM":"x"}}),
            json!({"create":{"test.js":"x".repeat(65537)}}),
            json!({"create":{"empty":"\0"}}),
            json!({"files":{"index.js":"new"},"remove":["obsolete.js"]}),
            json!({"create": (0..12).map(|n|(n.to_string(),"x")).collect::<BTreeMap<_,_>>(), "delete":["index.js"]}),
        ] {
            assert!(checked(bad.clone()).is_err(), "{bad}");
        }
    }
}
