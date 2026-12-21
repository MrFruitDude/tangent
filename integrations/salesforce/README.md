# Tangent for Salesforce

A Lightning component for case pages. From a case, people create Tangent issues from a template
or link existing issues and projects. They see each linked issue's status and priority, which
stay current. The server side is `server/src/support/salesforce.rs`.

## What is in here

- `lwc/tangentCase`: the component. It frames the page the Tangent server hosts at
  `/support/salesforce/component`. It hands that page a signed context with `postMessage`, sent
  to the Tangent server's origin only.
- `classes/TangentCaseController.cls`: signs the context. The context is an HS256 token naming
  the case, the user's email and name, and their Tangent permission set. It lives ten minutes,
  and the component asks for a new one before then.
- `permissionsets/`: three permission sets, enforced by the Tangent server.
  - **Tangent Admin**: everything, plus the component's settings.
  - **Tangent Create Issues**: create issues, and link or unlink issues and projects.
  - **Tangent Link Only**: link existing issues, nothing else.

  Each set grants the custom permissions in `customPermissions/`.
- `objects/Tangent_Settings__c`: a protected custom setting. It holds the Tangent server's
  address and the shared secret.
- `cspTrustedSites/Tangent`: lets Lightning frame your Tangent server. Change its address before
  you deploy.

## Install

1. **In Salesforce, create a connected app** with the client credentials flow, and give it a run-as
   user that can read cases, contacts and accounts, write case comments and edit cases.
2. **In Tangent, connect Salesforce** under Settings › Integrations › Salesforce. You enter:
   - your Salesforce address,
   - the connected app's consumer key and secret,
   - a shared secret you make up.
3. **Deploy this folder to your org**: `sf project deploy start -d force-app` after setting
   `cspTrustedSites/Tangent` to your server. Then, in Setup › Custom Settings › Tangent Settings,
   enter the server's address and the same shared secret.
4. **Add the component to the case page**: open a case, choose Edit Page, and drag Tangent from
   the custom components onto the page.
5. **Give people a permission set**: Tangent Admin, Tangent Create Issues or Tangent Link Only.

People whose Salesforce email belongs to a Tangent account act as that account and see what it
sees. Everyone else files as Tangent's Salesforce user, in public teams only. Private teams never
show in Salesforce.

## Tested

This has not been installed in a real Salesforce org. The cargo tests
(`server/tests/salesforce.rs`) run against a mock of Salesforce's REST API.
