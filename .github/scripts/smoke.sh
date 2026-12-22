#!/usr/bin/env bash
# Install, start, report and uninstall the files of the folder given, in a throwaway home.
export TOKENOMETRO_PORT=7999 TOKENOMETRO_UPDATE_CHECK=0 TOKENOMETRO_PRICE_REFRESH=0
set -euo pipefail
HOME="$RUNNER_TEMP/home"
export HOME USERPROFILE="$HOME" LOCALAPPDATA="$HOME/AppData"
mkdir -p "$HOME/.claude/projects" "$LOCALAPPDATA"
SETTINGS="$HOME/.claude/settings.json"
if [ "$RUNNER_OS" = "Windows" ]; then SETTINGS="$(cygpath -u "$SETTINGS")"; fi
cat > "$SETTINGS" <<'JSON'
{"hooks":{"SessionStart":[{"matcher":"startup","hooks":[{"type":"command","command":"echo other"}]}]},"statusLine":{"type":"command","command":"other-status"},"theme":"dark"}
JSON
BIN="$(cd "$1" && pwd)/tokenometro"
if [ -f "$BIN.exe" ]; then BIN="$BIN.exe"; fi
TOKENOMETRO_NO_START=1 "$BIN" install
check_settings() {
  node - "$SETTINGS" "$1" <<'JS'
const fs = require('fs');
const s = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
const cmds = [];
for (const e of (s.hooks && s.hooks.SessionStart) || []) for (const h of e.hooks || []) cmds.push([h.command || '', ...(h.args || [])].join(' '));
const ours = cmds.filter(c => /tokenometro(\.exe)?["']?\s+start(\s|$)/.test(c));
if (process.argv[3] === 'installed') {
  if (ours.length !== 1) { console.error('expected our hook once, got:', cmds); process.exit(1); }
  if (!cmds.includes('echo other')) { console.error('foreign hook lost:', cmds); process.exit(1); }
  if (!s.statusLine || s.statusLine.command !== 'other-status') { console.error('foreign statusLine changed'); process.exit(1); }
} else {
  if (ours.length !== 0) { console.error('our hook was left behind:', cmds); process.exit(1); }
  if (!cmds.includes('echo other')) { console.error('foreign hook lost:', cmds); process.exit(1); }
  if (!s.statusLine || s.statusLine.command !== 'other-status') { console.error('foreign statusLine changed'); process.exit(1); }
}
JS
}
check_settings installed
TOKENOMETRO_NO_START=1 "$BIN" install
check_settings installed
if [ "$RUNNER_OS" = "Windows" ]; then
  DEST="$(cygpath -u "$LOCALAPPDATA")/tokenometro"
else
  DEST="$HOME/.local/share/tokenometro"
fi
EXE="$DEST/tokenometro"
if [ -f "$EXE.exe" ]; then EXE="$EXE.exe"; fi
trap '"$EXE" uninstall >/dev/null 2>&1 || true' EXIT
"$EXE" start
code=000
# the data is only for who can read the key the server leaves next to its database
for ((i = 0; i < 50; i++)); do
  code=$(curl -s -o /dev/null -w '%{http_code}' -b "tokenometro_7999=$(cat "$DEST/.session" 2>/dev/null)" "http://127.0.0.1:7999/api/data" || true)
  [ "$code" = "200" ] && break
  sleep 0.2
done
if [ "$code" != "200" ]; then
  echo "/api/data answered $code"
  cat "$DEST/tracker.log" || true
  exit 1
fi
"$EXE" report > /dev/null
"$EXE" uninstall
if curl -s -o /dev/null "http://127.0.0.1:7999/health"; then
  echo "uninstall did not stop the server"
  exit 1
fi
check_settings removed
trap - EXIT
