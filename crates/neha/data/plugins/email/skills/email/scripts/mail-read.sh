#!/bin/sh
# Neha email plugin: read, search, and draft mail through himalaya v3.
#
# POSIX sh with no Python or Node dependency. This script never prints the
# Vault password; himalaya reads HIMALAYA_PASSWORD through the password
# command written into ./himalaya.toml.

TMPFILE=""
cleanup() {
  if [ -n "$TMPFILE" ]; then
    rm -f "$TMPFILE"
  fi
  return 0
}
trap cleanup 0
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

die() {
  printf 'mail-read.sh: %s\n' "$1" >&2
  exit 2
}

byte_length() {
  printf '%s' "$1" | wc -c | tr -d ' '
}

# Whether every byte is printable ASCII or a UTF-8 byte (no controls).
single_line_ok() {
  [ "$(printf '%s' "$1" | LC_ALL=C tr -d '\040-\176\200-\377' | wc -c | tr -d ' ')" = "0" ]
}

# Whether every byte is printable ASCII, UTF-8, tab, newline, or carriage return.
multiline_ok() {
  [ "$(printf '%s' "$1" | LC_ALL=C tr -d '\040-\176\200-\377\011\012\015' | wc -c | tr -d ' ')" = "0" ]
}

has_nonspace() {
  case "$1" in
    *[![:space:]]*) return 0 ;;
    *) return 1 ;;
  esac
}

is_uint() {
  case "$1" in
    ''|*[!0-9]*) return 1 ;;
    0) return 0 ;;
    0*) return 1 ;;
  esac
  return 0
}

valid_page() {
  is_uint "$1" || return 1
  [ "${#1}" -le 4 ] || return 1
  [ "$1" -ge 1 ] && [ "$1" -le 1000 ]
}

valid_page_size() {
  is_uint "$1" || return 1
  [ "${#1}" -le 2 ] || return 1
  [ "$1" -ge 1 ] && [ "$1" -le 50 ]
}

valid_port() {
  is_uint "$1" || return 1
  [ "${#1}" -le 5 ] || return 1
  [ "$1" -ge 1 ] && [ "$1" -le 65535 ]
}

valid_host() {
  h=$1
  [ -n "$h" ] || return 1
  [ "$(byte_length "$h")" -le 253 ] || return 1
  [ "$(printf '%s' "$h" | LC_ALL=C tr -d 'A-Za-z0-9.-' | wc -c | tr -d ' ')" = "0" ] || return 1
  case "$h" in
    .*|*.|-*|*-|*..*) return 1 ;;
  esac
  return 0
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

valid_relative_dir() {
  d=$1
  [ -n "$d" ] || return 1
  [ "$(byte_length "$d")" -le 256 ] || return 1
  single_line_ok "$d" || return 1
  case "$d" in
    /*|'~'*|*\\*|*:*|*/|*//*|*'*'*|*'?'*|*'<'*|*'>'*|*'|'*|*'"'*) return 1 ;;
  esac
  rest=$d
  while :; do
    case "$rest" in
      */*) comp=${rest%%/*}; rest=${rest#*/} ;;
      *) comp=$rest; rest="" ;;
    esac
    case "$comp" in
      ''|.|..) return 1 ;;
    esac
    [ -n "$rest" ] || break
  done
  return 0
}

# Refuses a symbolic link or a non-directory in any existing component.
check_dir_inside_cwd() {
  p="."
  rest=$1
  while :; do
    case "$rest" in
      */*) comp=${rest%%/*}; rest=${rest#*/} ;;
      *) comp=$rest; rest="" ;;
    esac
    p="$p/$comp"
    if [ -L "$p" ]; then
      return 1
    fi
    if [ -e "$p" ] && [ ! -d "$p" ]; then
      return 1
    fi
    [ -n "$rest" ] || break
  done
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

cmd_init() {
  email=""
  display_name=""
  imap_host=""
  imap_port=""
  smtp_host=""
  smtp_port=""
  imap_id_flag=0
  imap_starttls_flag=0
  smtp_starttls_flag=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --email)
        [ $# -ge 2 ] || die "--email needs a value"
        [ -n "$2" ] || die "--email must not be empty"
        email=$2
        shift 2
        ;;
      --display-name)
        [ $# -ge 2 ] || die "--display-name needs a value"
        [ -n "$2" ] || die "--display-name must not be empty"
        display_name=$2
        shift 2
        ;;
      --imap-host)
        [ $# -ge 2 ] || die "--imap-host needs a value"
        [ -n "$2" ] || die "--imap-host must not be empty"
        imap_host=$2
        shift 2
        ;;
      --imap-port)
        [ $# -ge 2 ] || die "--imap-port needs a value"
        [ -n "$2" ] || die "--imap-port must not be empty"
        imap_port=$2
        shift 2
        ;;
      --smtp-host)
        [ $# -ge 2 ] || die "--smtp-host needs a value"
        [ -n "$2" ] || die "--smtp-host must not be empty"
        smtp_host=$2
        shift 2
        ;;
      --smtp-port)
        [ $# -ge 2 ] || die "--smtp-port needs a value"
        [ -n "$2" ] || die "--smtp-port must not be empty"
        smtp_port=$2
        shift 2
        ;;
      --imap-id)
        imap_id_flag=1
        shift
        ;;
      --imap-starttls)
        imap_starttls_flag=1
        shift
        ;;
      --smtp-starttls)
        smtp_starttls_flag=1
        shift
        ;;
      *)
        die "unknown argument for init (expected --email, --display-name, --imap-host, --imap-port, --smtp-host, --smtp-port, --imap-id, --imap-starttls, --smtp-starttls)"
        ;;
    esac
  done

  [ -n "$email" ] || die "init needs --email <address>"
  valid_email "$email" || die "--email must be one valid bare email address"
  case "$email" in
    *'"'*|*\\*) die "--email must not contain quotes or backslashes" ;;
  esac
  if [ -n "$display_name" ]; then
    single_line_ok "$display_name" || die "--display-name must be one line without control characters"
    [ "$(byte_length "$display_name")" -le 128 ] || die "--display-name is at most 128 bytes"
    has_nonspace "$display_name" || die "--display-name must not be blank"
    case "$display_name" in
      *'"'*|*\\*) die "--display-name must not contain quotes or backslashes" ;;
    esac
  fi
  if [ -n "$imap_host" ]; then
    valid_host "$imap_host" || die "--imap-host must be a DNS name or IPv4 address"
  fi
  if [ -n "$smtp_host" ]; then
    valid_host "$smtp_host" || die "--smtp-host must be a DNS name or IPv4 address"
  fi
  if [ -n "$imap_port" ]; then
    valid_port "$imap_port" || die "--imap-port must be an integer from 1 to 65535"
  fi
  if [ -n "$smtp_port" ]; then
    valid_port "$smtp_port" || die "--smtp-port must be an integer from 1 to 65535"
  fi

  domain=$(printf '%s' "${email#*@}" | tr 'ABCDEFGHIJKLMNOPQRSTUVWXYZ' 'abcdefghijklmnopqrstuvwxyz')
  ded_imap_host=""
  ded_imap_port=""
  ded_smtp_host=""
  ded_smtp_port=""
  case "$domain" in
    qq.com|foxmail.com)
      ded_imap_host=imap.qq.com
      ded_imap_port=993
      ded_smtp_host=smtp.qq.com
      ded_smtp_port=465
      ;;
    163.com)
      ded_imap_host=imap.163.com
      ded_imap_port=993
      ded_smtp_host=smtp.163.com
      ded_smtp_port=465
      ;;
    126.com)
      ded_imap_host=imap.126.com
      ded_imap_port=993
      ded_smtp_host=smtp.126.com
      ded_smtp_port=465
      ;;
    yeah.net)
      ded_imap_host=imap.yeah.net
      ded_imap_port=993
      ded_smtp_host=smtp.yeah.net
      ded_smtp_port=465
      ;;
    exmail.qq.com|*.exmail.qq.com)
      ded_imap_host=imap.exmail.qq.com
      ded_imap_port=993
      ded_smtp_host=smtp.exmail.qq.com
      ded_smtp_port=465
      ;;
    aliyun.com)
      ded_imap_host=imap.aliyun.com
      ded_imap_port=993
      ded_smtp_host=smtp.aliyun.com
      ded_smtp_port=465
      ;;
    icloud.com|me.com|mac.com)
      ded_imap_host=imap.mail.me.com
      ded_imap_port=993
      ded_smtp_host=smtp.mail.me.com
      ded_smtp_port=587
      ;;
    fastmail.com)
      ded_imap_host=imap.fastmail.com
      ded_imap_port=993
      ded_smtp_host=smtp.fastmail.com
      ded_smtp_port=465
      ;;
    zoho.com)
      ded_imap_host=imap.zoho.com
      ded_imap_port=993
      ded_smtp_host=smtp.zoho.com
      ded_smtp_port=465
      ;;
    gmail.com|googlemail.com)
      ded_imap_host=imap.gmail.com
      ded_imap_port=993
      ded_smtp_host=smtp.gmail.com
      ded_smtp_port=465
      ;;
    outlook.com|hotmail.com|live.com|msn.com)
      ded_imap_host=outlook.office365.com
      ded_imap_port=993
      ded_smtp_host=smtp-mail.outlook.com
      ded_smtp_port=587
      ;;
  esac

  if [ -z "$imap_host" ] && [ -n "$ded_imap_host" ]; then
    imap_host=$ded_imap_host
  fi
  if [ -z "$smtp_host" ] && [ -n "$ded_smtp_host" ]; then
    smtp_host=$ded_smtp_host
  fi
  if [ -z "$imap_host" ] || [ -z "$smtp_host" ]; then
    die "unknown mail domain; pass --imap-host and --smtp-host (and optionally --imap-port and --smtp-port) for a custom server"
  fi
  if [ -z "$imap_port" ]; then
    if [ -z "$ded_imap_port" ] || [ "$imap_host" != "$ded_imap_host" ]; then
      ded_imap_port=993
    fi
    if [ "$imap_starttls_flag" -eq 1 ]; then
      ded_imap_port=143
    fi
    imap_port=$ded_imap_port
  fi
  if [ -z "$smtp_port" ]; then
    if [ -z "$ded_smtp_port" ] || [ "$smtp_host" != "$ded_smtp_host" ]; then
      ded_smtp_port=465
    fi
    if [ "$smtp_starttls_flag" -eq 1 ]; then
      ded_smtp_port=587
    fi
    smtp_port=$ded_smtp_port
  fi
  valid_port "$imap_port" || die "--imap-port must be an integer from 1 to 65535"
  valid_port "$smtp_port" || die "--smtp-port must be an integer from 1 to 65535"

  imap_starttls=0
  if [ "$imap_starttls_flag" -eq 1 ] || [ "$imap_port" = "143" ]; then
    imap_starttls=1
  fi
  smtp_starttls=0
  if [ "$smtp_starttls_flag" -eq 1 ] || [ "$smtp_port" = "587" ] || [ "$smtp_port" = "25" ]; then
    smtp_starttls=1
  fi
  if [ "$imap_starttls" -eq 1 ]; then
    imap_url="imap://${imap_host}:${imap_port}"
  else
    imap_url="imaps://${imap_host}:${imap_port}"
  fi
  if [ "$smtp_starttls" -eq 1 ]; then
    smtp_url="smtp://${smtp_host}:${smtp_port}"
  else
    smtp_url="smtps://${smtp_host}:${smtp_port}"
  fi

  imap_host_lc=$(printf '%s' "$imap_host" | tr 'ABCDEFGHIJKLMNOPQRSTUVWXYZ' 'abcdefghijklmnopqrstuvwxyz')
  imap_id=$imap_id_flag
  if [ "$imap_id" -eq 0 ]; then
    case "$imap_host_lc" in
      imap.qq.com|imap.163.com|imap.126.com|imap.yeah.net|imap.exmail.qq.com|imap.aliyun.com|imap.fastmail.com)
        imap_id=1
        ;;
    esac
  fi
  sasl_ir_off=0
  case "$imap_host_lc" in
    imap.qq.com|imap.163.com|imap.126.com|imap.yeah.net|imap.exmail.qq.com|imap.aliyun.com)
      sasl_ir_off=1
      ;;
  esac
  imap_user=$email
  case "$domain" in
    icloud.com|me.com|mac.com)
      imap_user=${email%@*}
      ;;
  esac
  if [ "$imap_host_lc" = "imap.mail.me.com" ]; then
    imap_user=${email%@*}
  fi

  tmpfile=$(mktemp ./.himalaya.toml.XXXXXX) || die "cannot create a temporary file in the current working directory"
  TMPFILE=$tmpfile
  {
    printf '%s\n' "# himalaya v3 configuration generated by the Neha email plugin."
    printf '%s\n' "# It stores no password; himalaya reads HIMALAYA_PASSWORD from the Vault."
    printf '%s\n' "[accounts.default]"
    printf '%s\n' "default = true"
    printf 'email = "%s"\n' "$email"
    if [ -n "$display_name" ]; then
      printf 'display-name = "%s"\n' "$display_name"
    fi
    printf '%s\n' "message.send.save-copy = false"
    printf 'imap.server = "%s"\n' "$imap_url"
    printf 'imap.sasl.plain.username = "%s"\n' "$imap_user"
    printf '%s\n' 'imap.sasl.plain.password.command = "printenv HIMALAYA_PASSWORD"'
    if [ "$imap_id" -eq 1 ]; then
      printf '%s\n' "imap.id.auto = true"
    fi
    if [ "$sasl_ir_off" -eq 1 ]; then
      printf '%s\n' "imap.sasl-ir = false"
    fi
    if [ "$imap_starttls" -eq 1 ]; then
      printf '%s\n' "imap.starttls = true"
    fi
    printf 'smtp.server = "%s"\n' "$smtp_url"
    printf 'smtp.sasl.plain.username = "%s"\n' "$email"
    printf '%s\n' 'smtp.sasl.plain.password.command = "printenv HIMALAYA_PASSWORD"'
    if [ "$smtp_starttls" -eq 1 ]; then
      printf '%s\n' "smtp.starttls = true"
    fi
  } > "$tmpfile" || die "cannot write himalaya.toml"
  mv -f "$tmpfile" ./himalaya.toml || die "cannot replace himalaya.toml"
  TMPFILE=""

  printf 'wrote himalaya.toml for %s\n' "$email"
  printf 'account: default\n'
  if [ "$imap_id" -eq 1 ]; then
    printf 'imap: %s (IMAP ID on)\n' "$imap_url"
  else
    printf 'imap: %s\n' "$imap_url"
  fi
  printf 'smtp: %s\n' "$smtp_url"
  printf '%s\n' "password: HIMALAYA_PASSWORD from the Vault (never stored in the file)"
  case "$domain" in
    outlook.com|hotmail.com|live.com|msn.com)
      printf '%s\n' "note: Microsoft accounts require OAuth2/XOAUTH2 for IMAP/SMTP; password login is usually refused."
      ;;
    gmail.com|googlemail.com)
      printf '%s\n' "note: Gmail needs an app password from a 2-Step Verification account."
      ;;
  esac
  printf '%s\n' "next: save the app password in Vault as himalaya-password and grant it to this Bot"
}

cmd_folders() {
  [ $# -eq 0 ] || die "folders takes no arguments"
  run_himalaya mailbox list
}

cmd_list() {
  folder=""
  page=1
  page_size=25
  while [ $# -gt 0 ]; do
    case "$1" in
      --folder)
        [ $# -ge 2 ] || die "--folder needs a value"
        [ -n "$2" ] || die "--folder must not be empty"
        folder=$2
        shift 2
        ;;
      --page)
        [ $# -ge 2 ] || die "--page needs a value"
        [ -n "$2" ] || die "--page must not be empty"
        page=$2
        shift 2
        ;;
      --page-size)
        [ $# -ge 2 ] || die "--page-size needs a value"
        [ -n "$2" ] || die "--page-size must not be empty"
        page_size=$2
        shift 2
        ;;
      *)
        die "unknown argument for list (expected --folder, --page, --page-size)"
        ;;
    esac
  done
  if [ -n "$folder" ]; then
    valid_mailbox "$folder" || die "--folder is not a valid mailbox name"
  fi
  valid_page "$page" || die "--page must be an integer from 1 to 1000"
  valid_page_size "$page_size" || die "--page-size must be an integer from 1 to 50"
  if [ -n "$folder" ]; then
    run_himalaya envelope list --mailbox="$folder" --page="$page" --page-size="$page_size"
  else
    run_himalaya envelope list --page="$page" --page-size="$page_size"
  fi
}

cmd_search() {
  [ $# -ge 1 ] || die "search needs a query as its first argument"
  query=$1
  shift
  folder=""
  page=1
  page_size=25
  while [ $# -gt 0 ]; do
    case "$1" in
      --folder)
        [ $# -ge 2 ] || die "--folder needs a value"
        [ -n "$2" ] || die "--folder must not be empty"
        folder=$2
        shift 2
        ;;
      --page)
        [ $# -ge 2 ] || die "--page needs a value"
        [ -n "$2" ] || die "--page must not be empty"
        page=$2
        shift 2
        ;;
      --page-size)
        [ $# -ge 2 ] || die "--page-size needs a value"
        [ -n "$2" ] || die "--page-size must not be empty"
        page_size=$2
        shift 2
        ;;
      *)
        die "unknown argument for search (expected a quoted query first, then --folder, --page, --page-size)"
        ;;
    esac
  done
  [ -n "$query" ] || die "search query must not be empty"
  [ "$(byte_length "$query")" -le 1024 ] || die "search query is at most 1024 bytes"
  single_line_ok "$query" || die "search query must be one line without control characters"
  if [ -n "$folder" ]; then
    valid_mailbox "$folder" || die "--folder is not a valid mailbox name"
  fi
  valid_page "$page" || die "--page must be an integer from 1 to 1000"
  valid_page_size "$page_size" || die "--page-size must be an integer from 1 to 50"
  if [ -n "$folder" ]; then
    run_himalaya envelope search --mailbox="$folder" --page="$page" --page-size="$page_size" -- "$query"
  else
    run_himalaya envelope search --page="$page" --page-size="$page_size" -- "$query"
  fi
}

cmd_read() {
  [ $# -ge 1 ] || die "read needs a message id"
  id=$1
  shift
  folder=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --folder)
        [ $# -ge 2 ] || die "--folder needs a value"
        [ -n "$2" ] || die "--folder must not be empty"
        folder=$2
        shift 2
        ;;
      *)
        die "unknown argument for read (expected <id>, then --folder)"
        ;;
    esac
  done
  valid_message_id "$id" || die "read needs a valid message id"
  if [ -n "$folder" ]; then
    valid_mailbox "$folder" || die "--folder is not a valid mailbox name"
  fi
  tmpfile=$(mktemp "${TMPDIR:-/tmp}/neha-mail-read.XXXXXX") || die "cannot create a temporary file for the message"
  TMPFILE=$tmpfile
  if [ -n "$folder" ]; then
    run_himalaya message read --mailbox="$folder" -- "$id" > "$tmpfile"
  else
    run_himalaya message read -- "$id" > "$tmpfile"
  fi
  status=$?
  if [ "$status" -ne 0 ]; then
    cat "$tmpfile"
    exit "$status"
  fi
  size=$(wc -c < "$tmpfile" | tr -d ' ')
  if [ "$size" -le 24000 ]; then
    cat "$tmpfile"
  else
    dd if="$tmpfile" bs=1 count=24000 2>/dev/null
    printf '\n...[truncated by the email plugin: %s bytes total]\n' "$size"
  fi
}

# Parses himalaya's JSON attachment list strictly and prints one top-level
# attachment "id" string per line. Fails closed on invalid JSON, a non-array
# "attachments" field, or any empty or control-character ID.
parse_attachment_ids() {
  LC_ALL=C awk '
  function fail() {
    failed = 1
    exit 1
  }
  function skip_ws(    c) {
    while (pos <= len) {
      c = substr(buf, pos, 1)
      if (c == " " || c == "\t" || c == "\n" || c == "\r") {
        pos++
      } else {
        break
      }
    }
  }
  function hex_digit(c,    i) {
    i = index("0123456789abcdefABCDEF", c)
    if (i == 0) fail()
    if (i > 16) return i - 7
    return i - 1
  }
  function parse_string(    c, esc, out, code, h1, h2, h3, h4, b1, b2, b3) {
    skip_ws()
    if (pos > len || substr(buf, pos, 1) != "\"") fail()
    pos++
    out = ""
    str_has_ctrl = 0
    while (pos <= len) {
      c = substr(buf, pos, 1)
      pos++
      if (c == "\"") {
        str_val = out
        return
      }
      if (c == "\\") {
        if (pos > len) fail()
        esc = substr(buf, pos, 1)
        pos++
        if (esc == "\"") {
          out = out "\""
        } else if (esc == "\\") {
          out = out "\\"
        } else if (esc == "/") {
          out = out "/"
        } else if (esc == "b") {
          str_has_ctrl = 1
          out = out "\b"
        } else if (esc == "f") {
          str_has_ctrl = 1
          out = out "\f"
        } else if (esc == "n") {
          str_has_ctrl = 1
          out = out "\n"
        } else if (esc == "r") {
          str_has_ctrl = 1
          out = out "\r"
        } else if (esc == "t") {
          str_has_ctrl = 1
          out = out "\t"
        } else if (esc == "u") {
          if (pos + 3 > len) fail()
          h1 = hex_digit(substr(buf, pos, 1))
          h2 = hex_digit(substr(buf, pos + 1, 1))
          h3 = hex_digit(substr(buf, pos + 2, 1))
          h4 = hex_digit(substr(buf, pos + 3, 1))
          pos += 4
          code = ((h1 * 16 + h2) * 16 + h3) * 16 + h4
          if (code < 32 || code == 127) {
            str_has_ctrl = 1
          } else if (code < 128) {
            out = out sprintf("%c", code)
          } else if (code < 2048) {
            b1 = 192 + int(code / 64)
            b2 = 128 + (code % 64)
            out = out sprintf("%c%c", b1, b2)
          } else {
            b1 = 224 + int(code / 4096)
            b2 = 128 + (int(code / 64) % 64)
            b3 = 128 + (code % 64)
            out = out sprintf("%c%c%c", b1, b2, b3)
          }
        } else {
          fail()
        }
      } else {
        if (c ~ /^[\001-\037]$/) fail()
        if (c == "\177") str_has_ctrl = 1
        out = out c
      }
    }
    fail()
  }
  function skip_number(    c, start) {
    skip_ws()
    if (pos <= len && substr(buf, pos, 1) == "-") pos++
    if (pos > len) fail()
    c = substr(buf, pos, 1)
    if (c == "0") {
      pos++
    } else if (c >= "1" && c <= "9") {
      pos++
      while (pos <= len) {
        c = substr(buf, pos, 1)
        if (c >= "0" && c <= "9") pos++
        else break
      }
    } else {
      fail()
    }
    if (pos <= len && substr(buf, pos, 1) == ".") {
      pos++
      start = pos
      while (pos <= len) {
        c = substr(buf, pos, 1)
        if (c >= "0" && c <= "9") pos++
        else break
      }
      if (pos == start) fail()
    }
    if (pos <= len) {
      c = substr(buf, pos, 1)
      if (c == "e" || c == "E") {
        pos++
        if (pos <= len) {
          c = substr(buf, pos, 1)
          if (c == "+" || c == "-") pos++
        }
        start = pos
        while (pos <= len) {
          c = substr(buf, pos, 1)
          if (c >= "0" && c <= "9") pos++
          else break
        }
        if (pos == start) fail()
      }
    }
  }
  function skip_value(depth,    c) {
    if (depth > 64) fail()
    skip_ws()
    if (pos > len) fail()
    c = substr(buf, pos, 1)
    if (c == "\"") {
      parse_string()
    } else if (c == "{") {
      pos++
      skip_ws()
      if (pos <= len && substr(buf, pos, 1) == "}") {
        pos++
        return
      }
      while (1) {
        parse_string()
        skip_ws()
        if (pos > len || substr(buf, pos, 1) != ":") fail()
        pos++
        skip_value(depth + 1)
        skip_ws()
        if (pos > len) fail()
        c = substr(buf, pos, 1)
        if (c == ",") {
          pos++
        } else if (c == "}") {
          pos++
          return
        } else {
          fail()
        }
      }
    } else if (c == "[") {
      pos++
      skip_ws()
      if (pos <= len && substr(buf, pos, 1) == "]") {
        pos++
        return
      }
      while (1) {
        skip_value(depth + 1)
        skip_ws()
        if (pos > len) fail()
        c = substr(buf, pos, 1)
        if (c == ",") {
          pos++
        } else if (c == "]") {
          pos++
          return
        } else {
          fail()
        }
      }
    } else if (substr(buf, pos, 4) == "true") {
      pos += 4
    } else if (substr(buf, pos, 5) == "false") {
      pos += 5
    } else if (substr(buf, pos, 4) == "null") {
      pos += 4
    } else if (c == "-" || (c >= "0" && c <= "9")) {
      skip_number()
    } else {
      fail()
    }
  }
  function parse_attachment_object(    c, key, has_id, att_id) {
    skip_ws()
    if (pos > len || substr(buf, pos, 1) != "{") fail()
    pos++
    skip_ws()
    if (pos <= len && substr(buf, pos, 1) == "}") fail()
    has_id = 0
    att_id = ""
    while (1) {
      parse_string()
      key = str_val
      skip_ws()
      if (pos > len || substr(buf, pos, 1) != ":") fail()
      pos++
      if (key == "id") {
        if (has_id) fail()
        parse_string()
        if (str_val == "" || str_has_ctrl) fail()
        att_id = str_val
        has_id = 1
      } else {
        skip_value(2)
      }
      skip_ws()
      if (pos > len) fail()
      c = substr(buf, pos, 1)
      if (c == ",") {
        pos++
      } else if (c == "}") {
        pos++
        break
      } else {
        fail()
      }
    }
    if (!has_id) fail()
    ids[++n_ids] = att_id
  }
  function parse_attachments_array(    c) {
    skip_ws()
    if (pos > len || substr(buf, pos, 1) != "[") fail()
    pos++
    skip_ws()
    if (pos <= len && substr(buf, pos, 1) == "]") {
      pos++
      return
    }
    while (1) {
      parse_attachment_object()
      skip_ws()
      if (pos > len) fail()
      c = substr(buf, pos, 1)
      if (c == ",") {
        pos++
      } else if (c == "]") {
        pos++
        return
      } else {
        fail()
      }
    }
  }
  function parse_root(    c, key) {
    skip_ws()
    if (pos > len || substr(buf, pos, 1) != "{") fail()
    pos++
    skip_ws()
    if (pos <= len && substr(buf, pos, 1) == "}") {
      pos++
      return
    }
    while (1) {
      parse_string()
      key = str_val
      skip_ws()
      if (pos > len || substr(buf, pos, 1) != ":") fail()
      pos++
      if (key == "attachments") {
        if (found_attachments) fail()
        found_attachments = 1
        parse_attachments_array()
      } else {
        skip_value(1)
      }
      skip_ws()
      if (pos > len) fail()
      c = substr(buf, pos, 1)
      if (c == ",") {
        pos++
      } else if (c == "}") {
        pos++
        return
      } else {
        fail()
      }
    }
  }
  {
    buf = buf $0 "\n"
  }
  END {
    if (failed) exit 1
    len = length(buf)
    pos = 1
    n_ids = 0
    found_attachments = 0
    parse_root()
    skip_ws()
    if (pos <= len || !found_attachments) fail()
    for (i = 1; i <= n_ids; i++) {
      print ids[i]
    }
  }
  ' < "$1"
}

cmd_attachments() {
  [ $# -ge 1 ] || die "attachments needs a message id"
  id=$1
  shift
  dir=attachments
  inline_flag=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --dir)
        [ $# -ge 2 ] || die "--dir needs a value"
        [ -n "$2" ] || die "--dir must not be empty"
        dir=$2
        shift 2
        ;;
      --inline)
        inline_flag=1
        shift
        ;;
      *)
        die "unknown argument for attachments (expected <id>, then --dir, --inline)"
        ;;
    esac
  done
  valid_message_id "$id" || die "attachments needs a valid message id"
  valid_relative_dir "$dir" || die "--dir must be a relative directory inside the working directory, without . or .. components"
  check_dir_inside_cwd "$dir" || die "--dir must not pass through a symbolic link or a file"
  mkdir -p "./$dir" || die "cannot create the attachment directory"
  # List the parts first so one message cannot download an unbounded set of
  # files; himalaya also refuses messages over 200 parts and 8 nesting levels.
  tmpfile=$(mktemp "${TMPDIR:-/tmp}/neha-mail-attachments.XXXXXX") || die "cannot create a temporary file for the attachment list"
  TMPFILE=$tmpfile
  if [ "$inline_flag" -eq 1 ]; then
    run_himalaya attachment list --inline -- "$id" > "$tmpfile"
  else
    run_himalaya attachment list -- "$id" > "$tmpfile"
  fi
  status=$?
  if [ "$status" -ne 0 ]; then
    cat "$tmpfile"
    exit "$status"
  fi
  ids=$(parse_attachment_ids "$tmpfile") || die "cannot read the attachment list; refusing to download"
  if [ -z "$ids" ]; then
    count=0
  else
    count=$(printf '%s\n' "$ids" | wc -l | tr -d ' ')
  fi
  if [ "$count" -gt 32 ]; then
    die "message has $count attachments; download is capped at 32"
  fi
  set -- attachment download --dir="./$dir"
  if [ "$inline_flag" -eq 1 ]; then
    set -- "$@" --inline
  fi
  set -- "$@" -- "$id"
  case "$-" in
    *f*) had_noglob=1 ;;
    *) had_noglob=0; set -f ;;
  esac
  old_ifs=$IFS
  IFS='
'
  for att_id in $ids; do
    if [ -n "$att_id" ]; then
      set -- "$@" "$att_id"
    fi
  done
  IFS=$old_ifs
  if [ "$had_noglob" -eq 0 ]; then
    set +f
  fi
  run_himalaya "$@"
}

cmd_draft() {
  to=""
  subject=""
  body=""
  folder=drafts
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
      --folder)
        [ $# -ge 2 ] || die "--folder needs a value"
        [ -n "$2" ] || die "--folder must not be empty"
        folder=$2
        shift 2
        ;;
      *)
        die "unknown argument for draft (expected --to, --subject, --body, --folder)"
        ;;
    esac
  done
  [ -n "$to" ] || die "draft needs --to <address>"
  normalize_email_list "$to" || die "draft --to must be a comma-separated list of bare email addresses"
  to_clean=$TO_CLEAN
  if [ -n "$subject" ]; then
    single_line_ok "$subject" || die "draft --subject must be one line without control characters"
    [ "$(byte_length "$subject")" -le 998 ] || die "draft --subject is at most 998 bytes"
  fi
  if [ -n "$body" ]; then
    multiline_ok "$body" || die "draft --body contains a control character other than newline, carriage return, or tab"
    [ "$(byte_length "$body")" -le 16000 ] || die "draft --body is at most 16000 bytes"
  fi
  if ! has_nonspace "$subject" && ! has_nonspace "$body"; then
    die "draft needs a non-blank --subject or --body"
  fi
  valid_mailbox "$folder" || die "--folder is not a valid mailbox name"

  tmpfile=$(mktemp "${TMPDIR:-/tmp}/neha-mail-draft.XXXXXX") || die "cannot create a temporary file for the draft"
  TMPFILE=$tmpfile
  # Compose without --json: under --json himalaya prints a template object
  # instead of the raw RFC 5322 message that message add saves.
  if [ -n "$subject" ] && [ -n "$body" ]; then
    "$HIMALAYA" --config "$CFG" --log-level error message compose --to="$to_clean" --subject="$subject" --body="$body" > "$tmpfile"
  elif [ -n "$subject" ]; then
    "$HIMALAYA" --config "$CFG" --log-level error message compose --to="$to_clean" --subject="$subject" < /dev/null > "$tmpfile"
  else
    "$HIMALAYA" --config "$CFG" --log-level error message compose --to="$to_clean" --body="$body" > "$tmpfile"
  fi
  status=$?
  if [ "$status" -ne 0 ]; then
    if [ -s "$tmpfile" ]; then
      cat "$tmpfile"
    fi
    exit "$status"
  fi
  run_himalaya message add --mailbox="$folder" --flag draft < "$tmpfile"
}

main() {
  [ $# -gt 0 ] || die "missing command; expected init, folders, list, search, read, attachments, or draft"
  command=$1
  shift
  case "$command" in
    init)
      cmd_init "$@"
      ;;
    folders|list|search|read|attachments|draft)
      require_setup
      "cmd_$command" "$@"
      ;;
    *)
      die "unknown command; expected init, folders, list, search, read, attachments, or draft"
      ;;
  esac
}

main "$@"
