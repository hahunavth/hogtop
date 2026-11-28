#!/usr/bin/env bash
set -euo pipefail

here=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=$(CDPATH= cd -- "$here/../.." && pwd)

cache="${XDG_CACHE_HOME:-$HOME/.cache}/hogtop-formal"
jar="$cache/tla2tools.jar"
jar_sha=936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88
jar_url=https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar

sync_file="$here/sync.sha256"
sync_rel="formal/queue/sync.sha256"
skill=".claude/skills/verify-queue/SKILL.md"

covered=(
  src/queue/mod.rs
  src/queue/admission.rs
  src/queue/home.rs
  src/run.rs
  src/model.rs
  tests/queue_race.rs
  tests/queue_run.rs
)

passing=(
  "queue.cfg|No error has been found."
  "queue-live.cfg|No error has been found."
  "queue-reuse.cfg|No error has been found."
)
breaking=(
  "breaks/no-cost-check.cfg|Invariant EveryHolderBudget is violated."
  "breaks/skip-smallest.cfg|Invariant EveryHolderBudget is violated."
  "breaks/ignore-holder-budget.cfg|Invariant EveryHolderBudget is violated."
  "breaks/oversize-company.cfg|Invariant OversizeAlone is violated."
  "breaks/skip-head.cfg|Action property HeadFirst is violated."
  "breaks/prefix-admit.cfg|Action property FirstCome is violated."
  "breaks/live-ticket.cfg|Invariant TicketOrder is violated."
  "breaks/keep-dead.cfg|Invariant Swept is violated."
  "breaks/ticket-only.cfg|Action property OwnAdmission is violated."
  "breaks/give-up-by-ticket.cfg|Action property OwnRecord is violated."
  "breaks/no-poll-fairness.cfg|Temporal properties were violated."
)

usage() {
  cat <<'EOF'
usage: formal/queue/check.sh [--check-sync | --write-sync]

  (no option)    check the hashes, then run every config
  --check-sync   compare the code with sync.sha256
  --write-sync   record the current hashes and commit in sync.sha256
EOF
}

cleanup() {
  if [ -n "${run_dir:-}" ] && [ "${keep_run:-0}" -eq 0 ]; then
    rm -rf "$run_dir"
  fi
}

hash_file() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d' ' -f1
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    echo "check.sh: needs shasum or sha256sum" >&2
    exit 2
  fi
}

fetch_jar() {
  mkdir -p "$cache"
  if [ -f "$jar" ] && [ "$(hash_file "$jar")" = "$jar_sha" ]; then
    return
  fi
  echo "check.sh: fetching $jar_url"
  local part="$jar.part"
  curl -fsSL -o "$part" "$jar_url" || {
    echo "check.sh: cannot download $jar_url" >&2
    exit 2
  }
  local got
  got=$(hash_file "$part")
  if [ "$got" != "$jar_sha" ]; then
    rm -f "$part"
    echo "check.sh: $jar_url has sha256 $got, expected $jar_sha" >&2
    exit 2
  fi
  mv "$part" "$jar"
}

find_java() {
  if java -version >/dev/null 2>&1; then
    java_cmd=(java)
  elif command -v mise >/dev/null 2>&1 && mise exec java@21 -- java -version >/dev/null 2>&1; then
    java_cmd=(mise exec java@21 -- java)
  else
    echo "check.sh: needs a java that runs (java -version), or mise with java@21" >&2
    exit 2
  fi
}

recorded_commit() {
  sed -n 's/^# sync-commit: //p' "$sync_file" 2>/dev/null | head -1
}

check_sync() {
  if [ ! -f "$sync_file" ]; then
    echo "check.sh: $sync_rel is missing; run formal/queue/check.sh --write-sync" >&2
    exit 1
  fi
  local changed=() missing=() unlisted=() path recorded current
  while read -r recorded path; do
    case "$recorded" in ''|'#'*) continue ;; esac
    if [ ! -f "$repo/$path" ]; then
      missing+=("$path")
      continue
    fi
    current=$(hash_file "$repo/$path")
    if [ "$current" != "$recorded" ]; then
      changed+=("$path")
    fi
  done < "$sync_file"
  for path in "${covered[@]}"; do
    if ! grep -qF "  $path" "$sync_file"; then
      unlisted+=("$path")
    fi
  done

  if [ ${#changed[@]} -eq 0 ] && [ ${#missing[@]} -eq 0 ] && [ ${#unlisted[@]} -eq 0 ]; then
    echo "sync: $(grep -c -v '^#' "$sync_file") files match at commit $(recorded_commit)"
    return
  fi
  echo "check.sh: the model is out of step with the code" >&2
  local file
  if [ ${#changed[@]} -gt 0 ]; then
    for file in "${changed[@]}"; do echo "  changed: $file" >&2; done
  fi
  if [ ${#missing[@]} -gt 0 ]; then
    for file in "${missing[@]}"; do echo "  gone:    $file" >&2; done
  fi
  if [ ${#unlisted[@]} -gt 0 ]; then
    for file in "${unlisted[@]}"; do echo "  not listed: $file" >&2; done
  fi
  echo "  recorded sync commit: $(recorded_commit)" >&2
  echo "Read $skill, then rerun the model." >&2
  exit 1
}

write_sync() {
  local commit tmp
  commit=$(git -C "$repo" rev-parse HEAD)
  tmp="$sync_file.tmp"
  {
    echo "# Files the model describes. Rewrite with formal/queue/check.sh --write-sync."
    echo "# sync-commit: $commit"
    local path
    for path in "${covered[@]}"; do
      printf '%s  %s\n' "$(hash_file "$repo/$path")" "$path"
    done
  } > "$tmp"
  mv "$tmp" "$sync_file"
  echo "sync: wrote $sync_rel at commit $commit"
}

run_config() {
  local cfg=$1 expect=$2 must=$3 name log status
  name=$(basename "$cfg" .cfg)
  log="$run_dir/$name.log"
  mkdir -p "$run_dir/states/$name"
  status=0
  ( cd "$here" && "${java_cmd[@]}" -XX:+UseParallelGC -cp "$jar" tlc2.TLC \
      -metadir "$run_dir/states/$name" -config "$cfg" -workers 2 queue.tla ) > "$log" 2>&1 || status=$?
  if grep -qF -- "$expect" "$log"; then
    case "$must:$status" in
      pass:0) echo "PASS $cfg: $expect" ;;
      fail:0)
        echo "FAIL $cfg: exited 0, expected $expect" >&2
        fail=$((fail + 1))
        ;;
      pass:*)
        echo "FAIL $cfg: exited $status, expected 0" >&2
        fail=$((fail + 1))
        ;;
      fail:*)
        if [ "$status" -ne 12 ] && [ "$status" -ne 13 ]; then
          echo "FAIL $cfg: exited $status, expected a TLC violation" >&2
          fail=$((fail + 1))
        else
          echo "PASS $cfg: $expect"
        fi
        ;;
    esac
  else
    echo "FAIL $cfg: exited $status without \"$expect\"; see $log" >&2
    fail=$((fail + 1))
  fi
}

main() {
  fail=0
  keep_run=0
  run_dir=""
  case "${1:-}" in
    --check-sync) check_sync; return ;;
    --write-sync) write_sync; return ;;
    "") ;;
    -h|--help) usage; return ;;
    *)
      usage >&2
      exit 2
      ;;
  esac

  check_sync
  find_java
  fetch_jar
  local state_root="${TMPDIR:-/tmp}"
  run_dir=$(mktemp -d "${state_root%/}/hogtop-formal.XXXXXX")
  trap cleanup EXIT
  local entry
  for entry in "${passing[@]}"; do
    run_config "${entry%|*}" "${entry#*|}" pass
  done
  for entry in "${breaking[@]}"; do
    run_config "${entry%|*}" "${entry#*|}" fail
  done
  local total=$((${#passing[@]} + ${#breaking[@]}))
  if [ "$fail" -ne 0 ]; then
    keep_run=1
    echo "check.sh: $fail of $total checks failed; the TLC logs stay in $run_dir" >&2
    exit 1
  fi
  echo "check.sh: all $total checks pass"
}

main "$@"
