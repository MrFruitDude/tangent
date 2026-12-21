# TMetric issue timer

In Settings › Integrations, search for **TMetric**, choose **Set up** and
enter your personal access token. Connect uses the active workspace from
your TMetric profile. Your token is stored in Keychain for this Tangent
server and user on this device. The Tangent server never receives it.

Open a synced issue on Mac and click **Start timer** in its properties.
Tangent sends the issue title, identifier and address directly to TMetric.
Start only on issues you’re allowed to share with that workspace. A time
entry links back to the issue. Click **Stop timer** on the same issue to
end the entry.

If another entry is running, finish it in TMetric or return to its issue.
Use **Refresh timer** to pick up changes. If a request times out, check
TMetric before retrying. The app checks the latest entry before writing.
Another client can still change the timeline between the check and the
write. TMetric’s [REST API](https://app.tmetric.com/api-docs/openapi.v3.json)
does not provide a conditional start in this flow.

**Disconnect** removes this device’s token and hides the issue control.
Running timers and historical entries remain in TMetric. To invalidate
a token, revoke it in TMetric.
