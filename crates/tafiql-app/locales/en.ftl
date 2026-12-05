# tafiql — English (fallback language)

app-title = tafiql
shell-subtitle = Native PostgreSQL client — Windowed Fetch, instant open.
language-toggle = Switch to Vietnamese

## Connection Profiles

profiles-heading = Connection Profiles
profiles-empty = No saved profiles yet. Fill in the form below and save.
profile-new = New
profile-form-heading = Profile
field-name = Name
field-host = Host
field-port = Port
field-user = User
field-database = Database
field-password = Password
field-sslmode = SSL mode
field-read-only = Read-only profile
password-placeholder = Stored in the OS keyring
password-placeholder-stored = Saved in the OS keyring — type to replace
sslmode-disable = disable
sslmode-prefer = prefer
sslmode-require = require
action-save = Save
action-connect = Connect
action-disconnect = Disconnect
profile-saved = Profile saved. The password is in the OS keyring, never in the profile file.
error-name-required = Give the profile a name.
error-host-required = Enter the host name or address of the server.
error-port-invalid = The port must be a number from 1 to 65535.
error-store = Could not save the profile: { $detail }

## Connection status

status-disconnected = Not connected
status-connecting = Connecting to { $profile }…
status-connected = Connected to { $profile }
status-connected-read-only = Connected to { $profile } — read-only
error-unreachable = Could not reach { $host }:{ $port }. Check that the server is running and that the host and port are right. ({ $detail })
error-auth = Authentication failed for user “{ $user }”. Check the user name and password. ({ $detail })
error-unknown-db = Database “{ $database }” does not exist on this server. Check the database name.
error-tls = The TLS handshake failed. Try another SSL mode. ({ $detail })
error-connect-other = Could not connect: { $detail }

## Editor and results

editor-placeholder = Type a SELECT and press Ctrl+Enter to run it.
action-run = Run
run-hint = Ctrl+Enter
result-idle = Run a query to see its rows here.
error-not-connected = Connect to a profile before running a query.
error-read-only-dml = This is a read-only profile, so statements that modify rows are refused. Turn off “Read-only profile” to change data.
error-read-only-ddl = This is a read-only profile, so statements that change the schema are refused. Turn off “Read-only profile” to change it.
error-position = at line { $line }, column { $column }
error-hint = Hint: { $hint }
error-connection-lost = The connection was lost. Connect again to continue. ({ $detail })
error-raw = { $text }
error-transaction-control = BEGIN, COMMIT and ROLLBACK are not supported yet: each statement runs and commits on its own.
error-password-missing = The server needs a password for user “{ $user }”, and none is saved for this profile. Type it in the Password field, then connect again.
result-row-count = { $count } rows
result-elapsed = { $ms } ms
result-truncated-notice = Showing the first { $count } rows. To scroll through every row, order the whole table by its primary key: SELECT * FROM table ORDER BY key.
result-row-estimate = ≈ { $count } rows
result-fetch-error = Couldn't load rows: { $detail }
grid-local-time = Local time: { $time }
viewer-subtitle = { $type } · row { $row }
viewer-json = JSON
viewer-hex = Hex
viewer-text = Text
viewer-copy = Copy
viewer-null = NULL — this cell has no value.
viewer-empty = Empty text.
viewer-clipped = Showing the first { $count } characters. Copy gets the whole value.
action-copy-all = Copy all
result-copied = Copied
error-multiple-statements = The editor holds more than one statement. Run them one at a time.

## Status bar

status-bar-connected = { $profile } · { $user }@{ $host }:{ $port }
status-bar-failed = Connection failed
status-read-only = read-only
status-affected = { $count } rows affected
status-executed = Statement executed
