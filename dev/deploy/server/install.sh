#!/usr/bin/env bash
# ACowork server installer (Linux).
#
# One artifact, one path: this script ships inside the server bundle
# (`acowork-core-<platform>.tar.gz`, under `server/`) next to the binaries,
# the relay systemd unit and the relay deployment runbooks.
#
#   sudo ./install.sh
#
# It installs the bundle into /usr/local/bin and registers the services the
# operator picks as systemd units. Manually-run work is NOT part of this
# script: DNS records and ICP 备案 stay with the operator — the relay path
# diagnoses those five prerequisites and refuses to start the relay until
# they pass.
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
BIN_DIR=/usr/local/bin
RELAY_CERT_ROOT=/etc/letsencrypt/live
RELAY_ETC=/etc/acowork-relay
RELAY_DATA=/var/lib/acowork-relay
RELAY_USER=acowork-relay

C_OK=$'\033[32m'; C_WARN=$'\033[33m'; C_ERR=$'\033[31m'; C_HL=$'\033[36m'; C_OFF=$'\033[0m'
ok()   { printf '  %s✓%s %s\n' "$C_OK" "$C_OFF" "$*"; }
warn() { printf '  %s!%s %s\n' "$C_WARN" "$C_OFF" "$*"; }
bad()  { printf '  %s✗%s %s\n' "$C_ERR" "$C_OFF" "$*"; }
step() { printf '\n%s== %s ==%s\n' "$C_HL" "$*" "$C_OFF"; }
die()  { printf '%sERROR:%s %s\n' "$C_ERR" "$C_OFF" "$*" >&2; exit 1; }

ask() {  # ask <prompt> <default>
  local reply
  read -r -p "$1${2:+ [$2]}: " reply || true
  printf '%s' "${reply:-${2:-}}"
}
ask_yn() {  # ask_yn <prompt> -> 0 = yes (default yes)
  local reply
  read -r -p "$1 [Y/n]: " reply || true
  case "${reply:-y}" in [Nn]*) return 1 ;; *) return 0 ;; esac
}
ask_secret() {
  local reply
  read -r -s -p "$1: " reply || true
  printf '\n' >&2
  printf '%s' "$reply"
}

# ── preflight ────────────────────────────────────────────────────────────────
[ "$(uname -s)" = Linux ] || die "this installer is Linux-only"
[ "$(id -u)" -eq 0 ] || die "run as root: sudo ./install.sh"
# `command -v systemctl` alone is not enough: container images and WSL ship the
# binary without systemd as PID 1, and the install would only fail halfway —
# after the binaries are already in /usr/local/bin. `/run/systemd/system` is
# the runtime marker systemd creates (`sd_booted()` checks the same path).
command -v systemctl >/dev/null && [ -d /run/systemd/system ] \
  || die "systemd must be running as PID 1 (no /run/systemd/system)"
# Every path needs curl: package download, the Gateway /health wait, and the
# public-IP lookup the relay diagnosis does.
command -v curl >/dev/null || die "curl is required"

# Services run as the invoking user (never root): the agent Runtimes a Node
# spawns inherit that identity, and `~/.acowork/*` is where every binary
# already keeps its data.
RUN_USER=${SUDO_USER:-root}
RUN_HOME=$(getent passwd "$RUN_USER" | cut -d: -f6)
[ -n "$RUN_HOME" ] || die "cannot resolve the home directory of $RUN_USER"

as_user() {  # run a command as RUN_USER, with its own HOME (data-dir root)
  if [ "$RUN_USER" = root ]; then HOME="$RUN_HOME" "$@"
  else sudo -u "$RUN_USER" env HOME="$RUN_HOME" "$@"; fi
}

as_relay() {  # run as the relay service user (readability diagnostics)
  if command -v runuser >/dev/null 2>&1; then runuser -u "$RELAY_USER" -- "$@"
  else sudo -u "$RELAY_USER" -- "$@"; fi
}

ARCH=$(uname -m)
case "$ARCH" in x86_64|amd64) ARCH=x86_64 ;; aarch64|arm64) ARCH=aarch64 ;; esac
PLATFORM="linux-$ARCH"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# ── 1. install source ────────────────────────────────────────────────────────
step "1/7 安装源"
echo "  1) GitHub 发布包（拉取最新 release）"
echo "  2) 本地包（目录 / .tar.gz）"
case "$(ask "选择" 1)" in
  2) SOURCE=local ;;
  *) SOURCE=github ;;
esac

PAYLOAD=$WORK/payload
mkdir -p "$PAYLOAD"

if [ "$SOURCE" = github ]; then
  step "2/7 下载发布包"
  TAG=$(curl -fsSL https://api.github.com/repos/acowork/ACowork/releases/latest \
        | grep -m1 '"tag_name"' | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/' || true)
  [ -n "$TAG" ] || die "取不到最新 release（网络或 GitHub API 限流）"
  tarball="acowork-core-$PLATFORM.tar.gz"
  base="https://github.com/acowork/ACowork/releases/download/$TAG"
  echo "  目标版本: $TAG"
  curl -fL -o "$WORK/$tarball" "$base/$tarball" || die "下载失败: $base/$tarball"
  if curl -fsSL -o "$WORK/SHA256SUMS.txt" "$base/SHA256SUMS.txt"; then
    ( cd "$WORK" && grep -F "$tarball" SHA256SUMS.txt | sha256sum -c - ) \
      && ok "SHA256 校验通过" || die "SHA256 校验失败 — 包损坏或被替换"
  else
    warn "发布页没有 SHA256SUMS.txt，跳过校验"
  fi
  tar -xzf "$WORK/$tarball" -C "$PAYLOAD"
else
  step "2/7 读取本地包"
  default_src=$(cd "$SCRIPT_DIR/.." && pwd)
  src=$(ask "本地包路径（目录或 .tar.gz）" "$default_src")
  if [ -d "$src" ]; then
    cp -R "$src/." "$PAYLOAD/"
  elif [ -f "$src" ]; then
    tar -xzf "$src" -C "$PAYLOAD" || die "解包失败: $src"
  else
    die "路径不存在: $src"
  fi
fi

for b in acowork-gateway acowork-node acowork-runtime; do
  [ -f "$PAYLOAD/$b" ] && [ -x "$PAYLOAD/$b" ] || die "包里缺少 $b — 不是有效的 server 包"
done
if [ ! -f "$PAYLOAD/acowork-relay" ]; then
  warn "包里没有 acowork-relay — 本次不能安装中继，只装 gateway/node"
fi

# ── 3. version check ─────────────────────────────────────────────────────────
step "3/7 版本检查"
ver_of() { "$1" --version 2>/dev/null | awk '{print $NF}' || true; }
TARGET_VERSION=$(ver_of "$PAYLOAD/acowork-gateway")
[ -n "$TARGET_VERSION" ] || die "读不到包内 acowork-gateway 的版本"

if INSTALLED_BIN=$(command -v acowork-gateway 2>/dev/null); then
  INSTALLED_VERSION=$(ver_of "$INSTALLED_BIN")
  echo "  已安装: v$INSTALLED_VERSION（$INSTALLED_BIN）"
  echo "  目标版本: v$TARGET_VERSION"
  ask_yn "覆盖安装？" || { echo "已取消。"; exit 0; }
else
  echo "  全新安装 v$TARGET_VERSION"
fi

# ── 4. binaries ──────────────────────────────────────────────────────────────
step "4/7 安装二进制到 $BIN_DIR"
installed=0
for f in "$PAYLOAD"/*; do
  [ -f "$f" ] || continue
  name=$(basename "$f")
  if [ -x "$f" ]; then install -m 0755 "$f" "$BIN_DIR/$name"
  else install -m 0644 "$f" "$BIN_DIR/$name"; fi
  installed=$((installed + 1))
done
# The LSP installer scripts must sit next to the binaries
# (`acowork-node/src/middleware/common/install_script.rs` resolves
# `{exe_dir}/lsp_install/`), and the bundle carries them as a directory.
if [ -d "$PAYLOAD/lsp_install" ]; then
  install -d -m 0755 "$BIN_DIR/lsp_install"
  cp -Rf "$PAYLOAD/lsp_install/." "$BIN_DIR/lsp_install/"
fi
ok "$installed 个文件已就位"
hash -r

# ── 5. which services ────────────────────────────────────────────────────────
step "5/7 要启动哪些服务"
echo "  1) gateway  — HTTP :19876 / MQTT :19875"
echo "  2) node     — 本机 Agent 运行时宿主（连本机 gateway）"
echo "  3) relay    — 中继（需域名 + 证书，见 server/relay-*.md）"
pick=$(ask "可多选，空格分隔" "1 2")
WANT_GATEWAY=0; WANT_NODE=0; WANT_RELAY=0
for n in $pick; do
  case "$n" in
    1) WANT_GATEWAY=1 ;;
    2) WANT_NODE=1 ;;
    3) WANT_RELAY=1 ;;
    *) die "无法识别的选项: $n" ;;
  esac
done
[ "$WANT_RELAY" -eq 1 ] && [ ! -f "$PAYLOAD/acowork-relay" ] && die "选了 relay，但包里没有 acowork-relay"
[ "$WANT_NODE" -eq 1 ] && [ "$WANT_GATEWAY" -eq 0 ] && echo "  (node 将连接一个已有 gateway，下一步填地址)"

unit_reload() { systemctl daemon-reload; }

# ── 6. gateway ───────────────────────────────────────────────────────────────
GW_MQTT=127.0.0.1:19875
if [ "$WANT_GATEWAY" -eq 1 ]; then
  step "6/7 配置 gateway"
  detected_ip=$(hostname -I 2>/dev/null | awk '{print $1}' || true)
  ADV=$(ask "其他机器访问本 Gateway 用的地址 (advertise host)" "${detected_ip:-127.0.0.1}")
  # ADV lands verbatim inside the unit's ExecStart: reject anything that would
  # split the argument for systemd (whitespace, quotes) or be read as a
  # specifier (`%`). Hostname / IPv4 / IPv6 characters only.
  case "$ADV" in
    ''|*[!A-Za-z0-9.:_-]*) die "advertise host 格式不对（只能是主机名或 IP）: $ADV" ;;
  esac

  # A standalone Node on the same box owns :19900/:19878 — the Gateway must
  # not spawn its own `local` node on top of it (runbook §2).
  spawn_flag=""
  [ "$WANT_NODE" -eq 1 ] && spawn_flag=" --no-spawn-local-node"

  cat >/etc/systemd/system/acowork-gateway.service <<UNIT
[Unit]
Description=ACowork Gateway
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=$RUN_USER
Environment=HOME=$RUN_HOME
ExecStart=$BIN_DIR/acowork-gateway --daemon --addr 0.0.0.0:19876 --mqtt-addr 0.0.0.0:19875 --advertise-host $ADV$spawn_flag
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
UNIT
  unit_reload
  systemctl enable acowork-gateway >/dev/null
  systemctl restart acowork-gateway

  printf '  等待 Gateway /health'
  for i in $(seq 1 30); do
    curl -fsS -o /dev/null http://127.0.0.1:19876/health 2>/dev/null && break
    printf '.'; sleep 1
    [ "$i" -eq 30 ] && die "Gateway 起不来：journalctl -u acowork-gateway -n 50"
  done
  printf '\n'; ok "Gateway 已启动 http://$ADV:19876"

  state=$(curl -fsS http://127.0.0.1:19876/api/status 2>/dev/null \
          | grep -o '"account_state":"[a-z_]*"' | head -1 | cut -d'"' -f4 || true)
  if [ "$state" != ready ]; then
    echo "  账号系统尚未初始化（account_state=${state:-unknown}），设置管理员密码："
    while :; do
      p1=$(ask_secret "admin 密码")
      [ -n "$p1" ] || { warn "密码不能为空"; continue; }
      [ "$p1" = "$(ask_secret '再输入一次')" ] || { warn "两次输入不一致"; continue; }
      printf '%s' "$p1" | as_user acowork-gateway admin-setup --password-stdin && break
      warn "设置失败，重试"
    done
    unset p1
    ok "管理员密码已设置"
  else
    ok "账号系统已初始化，跳过管理员密码"
  fi
  GW_MQTT="127.0.0.1:19875"
fi

# ── 6b. node ─────────────────────────────────────────────────────────────────
if [ "$WANT_NODE" -eq 1 ]; then
  step "6/7 配置 node"
  GW_MQTT=$(ask "Gateway MQTT 地址 (HOST:PORT)" "$GW_MQTT")

  token=""
  if as_user acowork-gateway nodes token create --ttl 2h >"$WORK/token.txt" 2>/dev/null; then
    token=$(awk '/Enrollment token created/{getline; print; exit}' "$WORK/token.txt")
  fi
  [ -n "$token" ] && ok "已签发一次性 enrollment token" || warn "没有 sign 到 token，将按默认（无主）方式 enroll"

  if [ -n "$token" ]; then
    as_user acowork-node enroll --gateway "$GW_MQTT" --token "$token" \
      || warn "enroll 未成功（gateway 未运行？）— 服务启动时会再试一次"
  else
    as_user acowork-node enroll --gateway "$GW_MQTT" \
      || warn "enroll 未成功（gateway 未运行？）"
  fi

  cat >/etc/systemd/system/acowork-node.service <<UNIT
[Unit]
Description=ACowork Node Agent
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=$RUN_USER
Environment=HOME=$RUN_HOME
ExecStart=$BIN_DIR/acowork-node start --gateway $GW_MQTT
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
UNIT
  unit_reload
  systemctl enable acowork-node >/dev/null
  systemctl restart acowork-node
  sleep 2
  systemctl is-active --quiet acowork-node \
    && ok "Node 已启动（日志: journalctl -u acowork-node -f）" \
    || warn "Node 未起：journalctl -u acowork-node -n 50"
fi

# ── 6c. relay ────────────────────────────────────────────────────────────────
relay_diag_dns() {  # relay_diag_dns <host> -> prints resolved addrs (empty = no record)
  getent ahosts "$1" 2>/dev/null | awk '{print $1}' | sort -u | tr '\n' ' ' || true
}
public_ip() {
  local ip
  for url in https://api.ipify.org https://ifconfig.me/ip; do
    ip=$(curl -fsS --max-time 5 "$url" 2>/dev/null | tr -d '[:space:]') || true
    case "$ip" in *[!0-9.]*|'') continue ;; esac
    printf '%s' "$ip"; return 0
  done
  return 1
}

if [ "$WANT_RELAY" -eq 1 ]; then
  step "6/7 配置 relay"
  echo "  人工前置（DNS 记录、ICP 备案、安全组）详见:"
  echo "    $SCRIPT_DIR/relay-selfhost-cn-deploy.md"
  echo "    $SCRIPT_DIR/relay-ecs-cloudflare-deploy.md"

  DOMAIN=$(ask "relay 域名（如 relay.example.com）")
  case "$DOMAIN" in
    '') die "relay 必须有域名（裸 IP 无法路由设备域）" ;;
    *[!a-z0-9.-]*) die "域名格式不对: $DOMAIN" ;;
  esac
  CERT_DIR=$RELAY_CERT_ROOT/$DOMAIN

  # The unit runs as an unprivileged user, so it must exist before any
  # permission diagnostic can mean anything.
  id -u "$RELAY_USER" >/dev/null 2>&1 \
    || useradd --system --no-create-home --shell /usr/sbin/nologin "$RELAY_USER"
  install -d -m 0755 "$RELAY_ETC"
  install -d -m 0750 -o "$RELAY_USER" -g "$RELAY_USER" "$RELAY_DATA"

  # Renewal hook: the relay does not hot-swap certificates, and acme.sh calls
  # this after a successful renewal (`--reloadcmd`).
  cat >"$RELAY_ETC/reload-cert.sh" <<SH
#!/bin/sh
set -e
D=$CERT_DIR
chown -R $RELAY_USER:$RELAY_USER "\$D"
chmod 750 "\$D"
chmod 640 "\$D/privkey.pem"
chmod 644 "\$D/fullchain.pem"
systemctl restart acowork-relay
logger -t acowork-relay-cert "cert reinstalled, relay restarted"
SH
  chmod 0750 "$RELAY_ETC/reload-cert.sh"

  # ── certificate ──
  if [ -s "$CERT_DIR/fullchain.pem" ] && [ -s "$CERT_DIR/privkey.pem" ]; then
    ok "沿用已有证书: $CERT_DIR"
  else
    echo "  没有现成证书。"
    echo "    1) 现在用 acme.sh 签发（DNS-01）"
    echo "    2) 我已有证书，自己放到 $CERT_DIR"
    if [ "$(ask "选择" 1)" = 1 ]; then
      EMAIL=$(ask "acme.sh 账号邮箱")
      [ -n "$EMAIL" ] || die "邮箱必填（证书到期通知）"
      echo "  1) 阿里云 DNS    2) Cloudflare"
      case "$(ask "DNS 服务商" 1)" in
        2)
          echo "  凭据: Cloudflare API Token（Zone:Read + DNS:Edit）"
          CF_Token=$(ask_secret "CF_Token")
          [ -n "$CF_Token" ] || die "凭据为空"
          export CF_Token; DNS_PLUGIN=dns_cf ;;
        *)
          echo "  凭据: 阿里云 RAM 子账号 AccessKey（AliyunDNSFullAccess）"
          Ali_Key=$(ask "Ali_Key")
          Ali_Secret=$(ask_secret "Ali_Secret")
          [ -n "$Ali_Key" ] && [ -n "$Ali_Secret" ] || die "凭据为空"
          export Ali_Key Ali_Secret; DNS_PLUGIN=dns_ali ;;
      esac

      ACME=$HOME/.acme.sh/acme.sh
      [ -x "$ACME" ] || curl -fsSL https://get.acme.sh | sh -s email="$EMAIL"
      [ -x "$ACME" ] || die "acme.sh 安装失败"
      "$ACME" --issue --server letsencrypt --dns "$DNS_PLUGIN" \
        -d "$DOMAIN" -d "*.$DOMAIN" || warn "签发返回非零（已签过会跳过，继续）"
      "$ACME" --install-cert -d "$DOMAIN" \
        --key-file "$CERT_DIR/privkey.pem" \
        --fullchain-file "$CERT_DIR/fullchain.pem" \
        --reloadcmd "$RELAY_ETC/reload-cert.sh" \
        || die "证书安装失败 — 看上面的 acme.sh 输出"
      ok "证书已签发并安装到 $CERT_DIR"
    else
      echo "  把 fullchain.pem / privkey.pem 放到 $CERT_DIR 后重跑本脚本。"
      ask_yn "已经放好了，继续？" || { warn "跳过 relay"; WANT_RELAY=0; }
    fi
  fi

  if [ "$WANT_RELAY" -eq 1 ]; then
    # ── five-step readiness diagnosis ──
    step "relay 就绪诊断（5 步）"
    diag_fail=0
    hint() { bad "$1"; echo "      → $2"; diag_fail=$((diag_fail + 1)); }

    pub=$(public_ip || true)
    [ -n "$pub" ] || warn "取不到本机公网 IP，解析只做非空校验"

    # 1. relay domain resolves to this machine
    a=$(relay_diag_dns "$DOMAIN")
    if [ -z "$a" ]; then
      hint "1) $DOMAIN 没有解析记录" "添加 A 记录 $DOMAIN → 本机公网 IP（runbook §2）"
    elif [ -n "$pub" ] && [[ " $a " != *" $pub "* ]]; then
      hint "1) $DOMAIN 解析到 [$a]，不是本机公网 IP $pub" "改 A 记录（runbook §2）"
    else
      ok "1) $DOMAIN → ${a% }"
    fi

    # 2. wildcard resolution (device domains)
    probe="acowork-$(head -c4 /dev/urandom | od -An -tx1 | tr -d ' \n').$DOMAIN"
    w=$(relay_diag_dns "$probe")
    if [ -z "$w" ]; then
      hint "2) 泛解析缺失：$probe 解析不到" "添加 A 记录 *.$DOMAIN → 本机公网 IP（runbook §2）"
    elif [ -n "$pub" ] && [[ " $w " != *" $pub "* ]]; then
      hint "2) 泛解析到 [$w]，不是本机公网 IP $pub" "改 *.$DOMAIN 的 A 记录（runbook §2）"
    else
      ok "2) *.$DOMAIN 泛解析 → ${w% }"
    fi

    # 3. certificate usable: covers both names, not expired, key matches, relay can read
    if [ ! -s "$CERT_DIR/fullchain.pem" ] || [ ! -s "$CERT_DIR/privkey.pem" ]; then
      hint "3) 证书文件缺失: $CERT_DIR" "重跑本脚本选自动签发（runbook §5）"
    else
      san=$(openssl x509 -in "$CERT_DIR/fullchain.pem" -noout -ext subjectAltName 2>/dev/null \
            || openssl x509 -in "$CERT_DIR/fullchain.pem" -noout -text | grep -A1 'Alternative Name' || true)
      cert_pub=$(openssl x509 -in "$CERT_DIR/fullchain.pem" -noout -pubkey 2>/dev/null | openssl md5 || true)
      key_pub=$(openssl pkey -in "$CERT_DIR/privkey.pem" -pubout 2>/dev/null | openssl md5 || true)
      if ! printf '%s' "$san" | grep -F "DNS:$DOMAIN" >/dev/null; then
        hint "3) 证书 SAN 不含 $DOMAIN" "证书要同时覆盖 $DOMAIN 和 *.$DOMAIN（runbook §5.1）"
      elif ! printf '%s' "$san" | grep -F "DNS:*.$DOMAIN" >/dev/null; then
        hint "3) 证书 SAN 不含 *.$DOMAIN" "泛域名证书需用 DNS-01 签发（runbook §5）"
      elif ! openssl x509 -in "$CERT_DIR/fullchain.pem" -noout -checkend 0 >/dev/null 2>&1; then
        hint "3) 证书已过期" "重签（runbook §10）"
      elif [ "$cert_pub" != "$key_pub" ]; then
        hint "3) privkey.pem 与 fullchain.pem 不匹配" "重新装证书（runbook §5.1）"
      elif ! as_relay head -c 1 "$CERT_DIR/privkey.pem" >/dev/null 2>&1; then
        hint "3) $RELAY_USER 读不到私钥" "按 runbook §6 修权限：chown/chmod + 父目录 755"
      else
        ok "3) 证书可用（SAN 覆盖两个名字，未过期，私钥匹配，$RELAY_USER 可读）"
      fi
    fi

    # 4. 443 is free
    if ss -ltnH 2>/dev/null | awk '{print $4}' | grep -E '[:.]443$' >/dev/null; then
      hint "4) 443 端口已被占用" "停掉占用 443 的服务（ss -ltnp | grep :443）"
    else
      ok "4) 443 端口空闲"
    fi

    # 5. inbound reachability — not observable from inside the machine
    echo "  5) 入站 443 是否放行，机器内探不到，需要你确认："
    echo "     · 云安全组已放行 443/TCP 入站"
    echo "     · 域名已完成 ICP 备案（境内 ECS 必需，否则跑几天会被拦）"
    if ask_yn "     以上两项都已完成？"; then
      ok "5) 入站放行已确认"
    else
      hint "5) 入站放行 / ICP 备案未确认" "见 runbook §1 与 §3"
    fi

    if [ "$diag_fail" -gt 0 ]; then
      warn "诊断未全过（$diag_fail 项待处理）— 本次跳过 relay，其余服务不受影响"
      WANT_RELAY=0
    else
      echo
      ok "5/5 通过 — relay 准备工作全部 OK"
      ask_yn "继续安装 relay？" || WANT_RELAY=0
    fi
  fi

  if [ "$WANT_RELAY" -eq 1 ]; then
    unit_src=$SCRIPT_DIR/acowork-relay.service
    [ -f "$unit_src" ] || die "找不到 unit 模板: $unit_src"
    sed "s/relay\.example\.com/$DOMAIN/g" "$unit_src" \
      >/etc/systemd/system/acowork-relay.service
    chmod 0644 /etc/systemd/system/acowork-relay.service
    unit_reload
    systemctl enable acowork-relay >/dev/null
    systemctl restart acowork-relay
    sleep 2
    if systemctl is-active --quiet acowork-relay; then
      ok "Relay 已启动（日志: journalctl -u acowork-relay -f）"
    else
      warn "Relay 未起：journalctl -u acowork-relay -n 50  /  namei -l $CERT_DIR/privkey.pem"
    fi
  fi
fi

# ── 7. summary ───────────────────────────────────────────────────────────────
step "7/7 安装完成"
echo "  版本:   v$TARGET_VERSION"
echo "  二进制: $BIN_DIR/acowork-*"
started=""
[ "$WANT_GATEWAY" -eq 1 ] && started="$started gateway"
[ "$WANT_NODE" -eq 1 ]    && started="$started node"
[ "$WANT_RELAY" -eq 1 ]   && started="$started relay"
if [ -n "$started" ]; then
  echo "  已启动:$started"
  for s in $started; do
    echo "    systemctl status acowork-$s | journalctl -u acowork-$s -f"
  done
else
  echo "  已启动: 无"
fi
[ "$WANT_GATEWAY" -eq 1 ] && echo "  Desktop 连接地址: http://$ADV:19876"
echo
echo "  下一步:"
echo "    · 打开 Desktop，填上面的地址，用 admin 账号登录"
echo "    · 想开中继（relay）: 按 $SCRIPT_DIR/relay-selfhost-cn-deploy.md 补齐后重跑本脚本"
echo "    · 升级: acowork-gateway self-update --version <新版本>"
