// The GraphQL documents the plugin sends to Tangent's GraphQL API (`/graphql`).
// server/tests/directory/embeds.rs reads this file and runs every document against a real
// server, so a change here that the API cannot answer fails the server's suite too. Keep each
// document a plain template literal; `${ISSUE_FIELDS}` is the only substitution.

export const ISSUE_FIELDS = `id identifier title description url priority priorityLabel createdAt
  team { id key name }
  state { id name type color position }
  assignee { id name }
  creator { id name }
  project { id name }
  attachments { nodes { id url title } }`;

/** Who I am and the teams I've joined (issues can be created only there). */
export const VIEWER = `query TangentPluginViewer {
  viewer { id name email teams { nodes { id key name } } }
}`;

/** Every issue with a link into this Figma file. */
export const LINKED_ISSUES = `query TangentPluginLinked($fileKey: String!) {
  issues(first: 100, filter: { attachments: { some: { url: { contains: $fileKey } } } }) {
    nodes { ${ISSUE_FIELDS} }
  }
}`;

/** Find an existing issue by identifier, title or description. */
export const SEARCH = `query TangentPluginSearch($term: String!) {
  searchIssues(term: $term, first: 20) { nodes { ${ISSUE_FIELDS} } }
}`;

/** What an issue's team offers when editing: statuses, members, projects. */
export const TEAM_OPTIONS = `query TangentPluginTeam($id: String!) {
  team(id: $id) {
    id key name
    states { nodes { id name type color position } }
    members { nodes { id name } }
    projects { nodes { id name } }
  }
}`;

export const CREATE_ISSUE = `mutation TangentPluginCreate($input: IssueCreateInput!) {
  issueCreate(input: $input) { success issue { ${ISSUE_FIELDS} } }
}`;

/** Link a page, frame or section to an issue (one link per issue and address). */
export const LINK = `mutation TangentPluginLink($issueId: String!, $url: String!, $title: String) {
  attachmentLinkURL(issueId: $issueId, url: $url, title: $title) { success attachment { id url title } }
}`;

export const UPDATE_ISSUE = `mutation TangentPluginUpdate($id: String!, $input: IssueUpdateInput!) {
  issueUpdate(id: $id, input: $input) { success issue { ${ISSUE_FIELDS} } }
}`;

export const UNLINK = `mutation TangentPluginUnlink($id: String!) {
  attachmentDelete(id: $id) { success }
}`;
