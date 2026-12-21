//! AWS: there is no sign-in a third party can act through. The wizard hands the person a
//! CloudFormation quick-create link that opens their own console on the stack, filled in; they
//! review it and click Create. The launch host can't see into the account, so there is no
//! `check`: the server's claim is the only word that it started.
//!
//! Assumes (AWS console, Dec 2026): the quick-create page
//! `https://<region>.console.aws.amazon.com/cloudformation/home?region=<region>#/stacks/create/review`
//! reads `templateURL`, `stackName` and `param_<Name>` from the fragment, takes a template only
//! from an S3 URL (`TANGENT_LAUNCH_AWS_TEMPLATE_URL`, the operator uploads
//! `/launch/aws-template.yaml` there once), and does not prefill `NoEcho` parameters. The
//! template (`launch/aws_template.rs`) runs one t4g.small (arm64) on Amazon Linux 2023.

use super::{Action, Context};

/// Regions with Graviton (t4g) instances.
pub const REGIONS: &[(&str, &str)] = &[
    ("us-east-1", "N. Virginia"),
    ("us-west-2", "Oregon"),
    ("ca-central-1", "Canada"),
    ("eu-central-1", "Frankfurt"),
    ("eu-west-1", "Ireland"),
    ("ap-southeast-1", "Singapore"),
];

/// A stack name CloudFormation takes: a letter first, then letters, digits and dashes.
pub fn stack_name(slug: &str) -> String {
    let label: String = slug.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>().to_ascii_lowercase();
    let label = label.trim_matches('-');
    let name = if label.is_empty() { "tangent".to_string() } else { format!("tangent-{label}") };
    name.chars().take(128).collect::<String>().trim_end_matches('-').to_string()
}

/// The console page that opens the stack ready to create, every parameter but the IAM
/// acknowledgement filled in.
pub fn quick_create_url(region: &str, template_url: &str, stack: &str, params: &[(&str, &str)]) -> String {
    let enc = crate::compat::oauth::encode;
    let mut q = vec![format!("templateURL={}", enc(template_url)), format!("stackName={}", enc(stack))];
    q.extend(params.iter().map(|(k, v)| format!("param_{k}={}", enc(v))));
    format!("https://{region}.console.aws.amazon.com/cloudformation/home?region={region}#/stacks/create/review?{}", q.join("&"))
}

pub fn deploy(cx: &mut Context<'_>) -> Result<Action, String> {
    let template = cx.host.config().aws_template_url.clone().ok_or("AWS isn't set up on this launch host.")?;
    let region = cx.launch.region.as_deref().filter(|r| REGIONS.iter().any(|(id, _)| id == r)).unwrap_or("us-east-1").to_string();
    let stack = stack_name(&cx.launch.slug);
    cx.save(serde_json::json!({ "stack_name": stack, "region": region })).map_err(|_| "Couldn't save the launch. Try again.".to_string())?;
    let url = quick_create_url(&region, &template, &stack, &[("LaunchUrl", cx.launch_url()), ("LaunchCode", &cx.code), ("Image", cx.image())]);
    Ok(Action::Link { url, label: "Open the AWS console".into() })
}
