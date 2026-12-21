'use strict';

// Actions: create or update an issue, add a comment or an attachment, create a project.
// Each is one GraphQL mutation against the connection's server.

const { gql, compact } = require('../lib/client');

const ISSUE_FIELDS = 'id identifier title description priority priorityLabel url dueDate createdAt updatedAt team { id key name } state { id name type } assignee { id name email } project { id name } labels { nodes { id name } }';

const flattenIssue = (i) => ({ ...i, labels: i.labels ? i.labels.nodes : [] });

const priority = {
  key: 'priority',
  label: 'Priority',
  required: false,
  choices: { 0: 'No priority', 1: 'Urgent', 2: 'High', 3: 'Medium', 4: 'Low' },
};

const issueRef = { key: 'issue_id', label: 'Issue', required: true, helpText: 'The issue identifier (such as ENG-42) or its id.' };

const issueSample = {
  id: 'issue-id',
  identifier: 'ENG-42',
  title: 'Search results skip archived projects',
  priority: 2,
  url: 'https://tangent.example.com/issue/ENG-42',
  team: { key: 'ENG' },
  state: { name: 'Todo', type: 'unstarted' },
  labels: [],
};

const issueInput = (data, creating) =>
  compact({
    teamId: creating ? data.team_id : undefined,
    title: data.title,
    description: data.description,
    priority: data.priority === undefined || data.priority === '' ? undefined : Number(data.priority),
    assigneeId: data.assignee_id,
    stateId: data.state_id,
    labelIds: data.label_ids,
    projectId: data.project_id,
    dueDate: data.due_date,
  });

const createIssue = {
  key: 'create_issue',
  noun: 'Issue',
  display: { label: 'Create Issue', description: 'Creates a new issue.' },
  operation: {
    inputFields: [
      { key: 'team_id', label: 'Team', required: true, dynamic: 'team_list.id.name', altersDynamicFields: true },
      { key: 'title', label: 'Title', required: true },
      { key: 'description', label: 'Description', type: 'text', required: false, helpText: 'Markdown. Mention someone: @ and their name (`@Sam Lee`) or the start of their email (`@sam`).' },
      priority,
      { key: 'state_id', label: 'Status', required: false, dynamic: 'state_list.id.name' },
      { key: 'assignee_id', label: 'Assignee', required: false, dynamic: 'user_list.id.name' },
      { key: 'label_ids', label: 'Labels', required: false, list: true, dynamic: 'label_list.id.name' },
      { key: 'project_id', label: 'Project', required: false, dynamic: 'project_list.id.name' },
      { key: 'due_date', label: 'Due date', type: 'datetime', required: false },
    ],
    perform: async (z, bundle) => {
      const input = issueInput(bundle.inputData, true);
      if (input.dueDate) input.dueDate = String(input.dueDate).slice(0, 10);
      const d = await gql(z, bundle, `mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { ${ISSUE_FIELDS} } } }`, { i: input });
      return flattenIssue(d.issueCreate.issue);
    },
    sample: issueSample,
  },
};

const updateIssue = {
  key: 'update_issue',
  noun: 'Issue',
  display: { label: 'Update Issue', description: 'Changes an existing issue. Only the fields you fill in change.' },
  operation: {
    inputFields: [
      issueRef,
      { key: 'title', label: 'Title', required: false },
      { key: 'description', label: 'Description', type: 'text', required: false },
      priority,
      { key: 'state_id', label: 'Status', required: false, dynamic: 'state_list.id.name' },
      { key: 'assignee_id', label: 'Assignee', required: false, dynamic: 'user_list.id.name' },
      { key: 'label_ids', label: 'Labels', required: false, list: true, dynamic: 'label_list.id.name', helpText: 'Replaces the issue’s labels.' },
      { key: 'project_id', label: 'Project', required: false, dynamic: 'project_list.id.name' },
      { key: 'due_date', label: 'Due date', type: 'datetime', required: false },
    ],
    perform: async (z, bundle) => {
      const input = issueInput(bundle.inputData, false);
      if (input.dueDate) input.dueDate = String(input.dueDate).slice(0, 10);
      const d = await gql(z, bundle, `mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { ${ISSUE_FIELDS} } } }`, {
        id: bundle.inputData.issue_id,
        i: input,
      });
      return flattenIssue(d.issueUpdate.issue);
    },
    sample: issueSample,
  },
};

const createComment = {
  key: 'create_comment',
  noun: 'Comment',
  display: { label: 'Create Comment', description: 'Adds a comment to an issue.' },
  operation: {
    inputFields: [issueRef, { key: 'body', label: 'Comment', type: 'text', required: true, helpText: 'Markdown.' }],
    perform: async (z, bundle) => {
      const d = await gql(z, bundle, 'mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body url createdAt issue { id identifier title } user { id name } } } }', {
        i: { issueId: bundle.inputData.issue_id, body: bundle.inputData.body },
      });
      return d.commentCreate.comment;
    },
    sample: { id: 'comment-id', body: 'Looks good to me.', issue: { identifier: 'ENG-42' } },
  },
};

const createAttachment = {
  key: 'create_attachment',
  noun: 'Attachment',
  display: { label: 'Create Issue Attachment', description: 'Links a URL to an issue as an attachment. Linking the same URL again updates it.' },
  operation: {
    inputFields: [
      issueRef,
      { key: 'url', label: 'URL', required: true },
      { key: 'title', label: 'Title', required: true },
      { key: 'subtitle', label: 'Subtitle', required: false },
    ],
    perform: async (z, bundle) => {
      const d = await gql(z, bundle, 'mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle createdAt issue { id identifier } } } }', {
        i: compact({ issueId: bundle.inputData.issue_id, url: bundle.inputData.url, title: bundle.inputData.title, subtitle: bundle.inputData.subtitle }),
      });
      return d.attachmentCreate.attachment;
    },
    sample: { id: 'attachment-id', url: 'https://example.com/ticket/1', title: 'Support ticket #1', issue: { identifier: 'ENG-42' } },
  },
};

const createProject = {
  key: 'create_project',
  noun: 'Project',
  display: { label: 'Create Project', description: 'Creates a new project.' },
  operation: {
    inputFields: [
      { key: 'name', label: 'Name', required: true },
      { key: 'team_ids', label: 'Teams', required: true, list: true, dynamic: 'team_list.id.name' },
      { key: 'description', label: 'Description', type: 'text', required: false },
      { key: 'lead_id', label: 'Lead', required: false, dynamic: 'user_list.id.name' },
      { key: 'status', label: 'Status', required: false, choices: { backlog: 'Backlog', planned: 'Planned', started: 'In Progress', paused: 'Paused', completed: 'Completed', canceled: 'Canceled' } },
      { key: 'target_date', label: 'Target date', type: 'datetime', required: false },
    ],
    perform: async (z, bundle) => {
      const data = bundle.inputData;
      const input = compact({
        name: data.name,
        teamIds: data.team_ids,
        description: data.description,
        leadId: data.lead_id,
        statusId: data.status,
        targetDate: data.target_date ? String(data.target_date).slice(0, 10) : undefined,
      });
      const d = await gql(z, bundle, 'mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { success project { id name description url state targetDate createdAt lead { id name } teams { nodes { id key name } } } } }', { i: input });
      const p = d.projectCreate.project;
      return { ...p, teams: p.teams ? p.teams.nodes : [] };
    },
    sample: { id: 'project-id', name: 'Faster search', state: 'planned', url: 'https://tangent.example.com/project/project-id', teams: [{ key: 'ENG' }] },
  },
};

module.exports = [createIssue, updateIssue, createComment, createAttachment, createProject];
