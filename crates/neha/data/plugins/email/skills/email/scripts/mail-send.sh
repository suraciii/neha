#!/bin/sh
# Neha email plugin: send, delete, and move mail through himalaya v3.
#
# POSIX sh with no Python or Node dependency. This script never prints the
# Vault password; himalaya reads HIMALAYA_PASSWORD through the password
# command written into ./himalaya.toml.

die() {
  printf 'mail-send.sh: %s\n' "$1" >&2
  exit 2
}

byte_length() {
  printf '%s' "$1" | wc -c | tr -d ' '
}

single_line_ok() {
  [ "$(printf '%s' "$1" | LC_ALL=C tr -d '\040-\176\200-\377' | wc -c | tr -d ' ')" = "0" ]
}

multiline_ok() {
  [ "$(printf '%s' "$1" | LC_ALL=C tr -d '\040-\176\200-\377\011\012\015' | wc -c | tr -d ' ')" = "0" ]
}

has_nonspace() {
  case "$1" in
    *[![:space:]]*) return 0 ;;
    *) return 1 ;;
  esac
}

valid_email() {
  e=$1
  [ -n "$e" ] || return 1
  [ "$(byte_length "$e")" -le 254 ] || return 1
  single_line_ok "$e" || return 1
  case "$e" in
    *' '*) return 1 ;;
    *@*@*) return 1 ;;
    *@*) ;;
    *) return 1 ;;
  esac
  u=${e%@*}
  d=${e#*@}
  [ -n "$u" ] && [ -n "$d" ] || return 1
  case "$d" in
    *.*) ;;
    *) return 1 ;;
  esac
  case "$d" in
    .*|*.|*..*) return 1 ;;
  esac
  return 0
}

# Normalizes a comma-separated list of bare addresses into TO_CLEAN.
normalize_email_list() {
  rest=$1
  TO_CLEAN=""
  [ -n "$rest" ] || return 1
  while :; do
    case "$rest" in
      *,*) part=${rest%%,*}; rest=${rest#*,}; more=1 ;;
      *) part=$rest; more=0 ;;
    esac
    while :; do
      case "$part" in
        ' '*) part=${part#?} ;;
        *) break ;;
      esac
    done
    while :; do
      case "$part" in
        *' ') part=${part%?} ;;
        *) break ;;
      esac
    done
    valid_email "$part" || return 1
    if [ -z "$TO_CLEAN" ]; then
      TO_CLEAN=$part
    else
      TO_CLEAN="$TO_CLEAN,$part"
    fi
    [ "$more" -eq 1 ] || break
  done
  [ "$(byte_length "$TO_CLEAN")" -le 254 ] || return 1
  return 0
}

valid_mailbox() {
  m=$1
  [ -n "$m" ] || return 1
  [ "$(byte_length "$m")" -le 256 ] || return 1
  single_line_ok "$m" || return 1
  has_nonspace "$m"
}

valid_message_id() {
  i=$1
  [ -n "$i" ] || return 1
  [ "$(byte_length "$i")" -le 200 ] || return 1
  single_line_ok "$i" || return 1
  case "$i" in
    *[[:space:]]*|-*) return 1 ;;
  esac
  return 0
}

require_setup() {
  CFG="$PWD/himalaya.toml"
  [ -f "$CFG" ] || die "himalaya.toml is missing in the current working directory; run 'mail-read init --email <address>' first"
  if command -v himalaya >/dev/null 2>&1; then
    HIMALAYA=$(command -v himalaya)
  elif [ -n "${HOME:-}" ] && [ -x "$HOME/.neha/.local/bin/himalaya" ]; then
    HIMALAYA="$HOME/.neha/.local/bin/himalaya"
  else
    die "himalaya v3 was not found on PATH or in ~/.neha/.local/bin; Hosted Workers include it, and a Local Computer needs it installed"
  fi
}

run_himalaya() {
  "$HIMALAYA" --config "$CFG" --json --log-level error "$@"
}

cmd_send() {
  to=""
  subject=""
  body=""
  reply_to=""
  folder=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --to)
        [ $# -ge 2 ] || die "--to needs a value"
        [ -n "$2" ] || die "--to must not be empty"
        to=$2
        shift 2
        ;;
      --subject)
        [ $# -ge 2 ] || die "--subject needs a value"
        [ -n "$2" ] || die "--subject must not be empty"
        subject=$2
        shift 2
        ;;
      --body)
        [ $# -ge 2 ] || die "--body needs a value"
        [ -n "$2" ] || die "--body must not be empty"
        body=$2
        shift 2
        ;;
      --reply-to)
        [ $# -ge 2 ] || die "--reply-to needs a value"
        [ -n "$2" ] || die "--reply-to must not be empty"
        reply_to=$2
        shift 2
        ;;
      --folder)
        [ $# -ge 2 ] || die "--folder needs a value"
        [ -n "$2" ] || die "--folder must not be empty"
        folder=$2
        shift 2
        ;;
      *)
        die "unknown argument for send (expected --to, --subject, --body, --reply-to, --folder)"
        ;;
    esac
  done
  [ -n "$to" ] || die "send needs --to <address>"
  normalize_email_list "$to" || die "send --to must be a comma-separated list of bare email addresses"
  subject_clean=$subject
  if [ -n "$subject" ]; then
    single_line_ok "$subject" || die "send --subject must be one line without control characters"
    [ "$(byte_length "$subject")" -le 998 ] || die "send --subject is at most 998 bytes"
  fi
  if [ -n "$body" ]; then
    multiline_ok "$body" || die "send --body contains a control character other than newline, carriage return, or tab"
    [ "$(byte_length "$body")" -le 16000 ] || die "send --body is at most 16000 bytes"
  fi
  if ! has_nonspace "$subject_clean" && ! has_nonspace "$body"; then
    die "send needs a non-blank --subject or --body"
  fi
  if [ -n "$reply_to" ]; then
    valid_message_id "$reply_to" || die "--reply-to is not a valid message id"
  fi
  if [ -n "$folder" ]; then
    [ -n "$reply_to" ] || die "--folder is only valid together with --reply-to"
    valid_mailbox "$folder" || die "--folder is not a valid mailbox name"
  fi
  to_clean=$TO_CLEAN
  if [ -n "$reply_to" ]; then
    set -- message reply --send --to="$to_clean"
    if [ -n "$folder" ]; then
      set -- "$@" --mailbox="$folder"
    fi
    if [ -n "$subject" ]; then
      set -- "$@" --subject="$subject"
    fi
    if [ -n "$body" ]; then
      set -- "$@" --body="$body"
    fi
    set -- "$@" -- "$reply_to"
    run_himalaya "$@" < /dev/null
  else
    set -- message compose --send --to="$to_clean"
    if [ -n "$subject" ]; then
      set -- "$@" --subject="$subject"
    fi
    if [ -n "$body" ]; then
      set -- "$@" --body="$body"
    fi
    run_himalaya "$@" < /dev/null
  fi
}

cmd_delete() {
  folder=""
  id=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --folder)
        [ $# -ge 2 ] || die "--folder needs a value"
        [ -n "$2" ] || die "--folder must not be empty"
        folder=$2
        shift 2
        ;;
      --id)
        [ $# -ge 2 ] || die "--id needs a value"
        [ -n "$2" ] || die "--id must not be empty"
        id=$2
        shift 2
        ;;
      *)
        die "unknown argument for delete (expected --folder, --id)"
        ;;
    esac
  done
  [ -n "$folder" ] || die "delete needs --folder <mailbox>"
  [ -n "$id" ] || die "delete needs --id <message-id>"
  valid_mailbox "$folder" || die "--folder is not a valid mailbox name"
  valid_message_id "$id" || die "--id is not a valid message id"
  run_himalaya message delete --mailbox="$folder" -- "$id"
}

cmd_move() {
  from=""
  to=""
  id=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --from)
        [ $# -ge 2 ] || die "--from needs a value"
        [ -n "$2" ] || die "--from must not be empty"
        from=$2
        shift 2
        ;;
      --to)
        [ $# -ge 2 ] || die "--to needs a value"
        [ -n "$2" ] || die "--to must not be empty"
        to=$2
        shift 2
        ;;
      --id)
        [ $# -ge 2 ] || die "--id needs a value"
        [ -n "$2" ] || die "--id must not be empty"
        id=$2
        shift 2
        ;;
      *)
        die "unknown argument for move (expected --from, --to, --id)"
        ;;
    esac
  done
  [ -n "$from" ] || die "move needs --from <mailbox>"
  [ -n "$to" ] || die "move needs --to <mailbox>"
  [ -n "$id" ] || die "move needs --id <message-id>"
  valid_mailbox "$from" || die "--from is not a valid mailbox name"
  valid_mailbox "$to" || die "--to is not a valid mailbox name"
  valid_message_id "$id" || die "--id is not a valid message id"
  run_himalaya message move --from="$from" --to="$to" -- "$id"
}

main() {
  [ $# -gt 0 ] || die "missing command; expected send, delete, or move"
  command=$1
  shift
  case "$command" in
    send|delete|move)
      require_setup
      "cmd_$command" "$@"
      ;;
    *)
      die "unknown command; expected send, delete, or move"
      ;;
  esac
}

main "$@"
