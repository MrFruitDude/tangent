'use strict';

// Search: find an issue by identifier or by words in it.

const { gql } = require('../lib/client');

const FIELDS = 'id identifier title description priority url createdAt updatedAt team { id key name } state { id name type } assignee { id name email } labels { nodes { id name } }';
const flatten = (i) => ({ ...i, labels: i.labels ? i.labels.nodes : [] });

const findIssue = {
  key: 'find_issue',
  noun: 'Issue',
  display: { label: 'Find Issue', description: 'Finds an issue by its identifier (such as ENG-42) or by words in its title or description.' },
  operation: {
    inputFields: [{ key: 'query', label: 'Identifier or words', required: true }],
    perform: async (z, bundle) => {
      const q = String(bundle.inputData.query).trim();
      if (/^[A-Za-z][A-Za-z0-9]*-\d+$/.test(q)) {
        try {
          const d = await gql(z, bundle, `query($id: String!) { issue(id: $id) { ${FIELDS} } }`, { id: q.toUpperCase() });
          if (d.issue) return [flatten(d.issue)];
        } catch (e) {
          // Not an identifier after all: fall back to a text search.
        }
      }
      const d = await gql(z, bundle, `query($t: String!) { searchIssues(term: $t, first: 10) { nodes { ${FIELDS} } } }`, { t: q });
      return d.searchIssues.nodes.map(flatten);
    },
    sample: { id: 'issue-id', identifier: 'ENG-42', title: 'Search results skip archived projects', url: 'https://tangent.example.com/issue/ENG-42', labels: [] },
  },
};

module.exports = [findIssue];
