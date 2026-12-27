# Dropbox and OneDrive

Dropbox HTTP API v2 and Microsoft Graph v1.0, with OAuth 2.0 and PKCE as public clients. The interface offers both. OneDrive accepts personal, work and school accounts, but only personal ones were validated with the real service. In the others, Graph does not restore deleted items, and may alter Office files as they arrive: the upload is confirmed with the content that was sent, and the altered content follows as a remote change.

Each service implements one interface, `Storage`: names, items, changes, transfers and recoverable changes. The shared layer turns it into sign-in, observation, execution and recovery, so the synchronization rules are written once.

## What differs from Google

- Neither service numbers its revisions. A ledger for each account assigns increasing versions to the opaque tags they report, shared by observation and execution. It restarts from the last checkpoint, so an item can receive a later version with the same content; content evidence decides whether it changed.
- An identity cannot be reserved. Creation by name takes its place, because both services refuse a second item with the same name.
- An item cannot carry an execution marker. Recovery relies on conditional requests and on the resulting state.
- Names are compared without letter case. Two local names that the service would take as one are reported and never renamed automatically.

## Limits of the services

- Dropbox cannot restore a folder, only its files. Refusing the deletion of a folder deleted there remains a reported problem.
- Dropbox cannot change only the letter case of a name.
- Dropbox creates missing parent folders. Destinations are read again before the request that publishes an item.
- Dropbox moves and folder deletions accept no condition. They are sent right after the item was read again; deletions stay recoverable.
- Dropbox compares the whole redirect address, so sign-in uses one of three registered ports.
- Dropbox documents that cannot be downloaded, and every `.paper`, `.papert`, `.gdoc`, `.gsheet`
  and `.gslides` file, are native references that open in the browser. Opening one asks the
  service for its current address, and falls back to its folder when there is none. Symbolic links are not supported.
- An OneDrive upload session takes the name of a new file at once with an empty file, which its
  feed does not report and which stays when the upload is interrupted. Files that fit in one
  request are sent without a session, and an empty file in the place of a new one receives its
  content.
- OneNote notebooks are native references too, with the extension `.dsone`. The service also
  reports the files of a notebook, without a hash; whatever is inside an item that is not a
  folder is left out of the observation.

## Safety

Only recoverable deletion exists; the clients have no permanent deletion request. Credentials reach only the configured addresses: redirects are not followed, and pre-authenticated addresses receive no credentials.

Consult Rustdoc and executable tests for technical contracts.
