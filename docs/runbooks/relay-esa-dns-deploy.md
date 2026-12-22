# acowork-relay 境内部署 · ESA 托管 DNS 路线

> 目标：域名 DNS 托管在**阿里云边缘安全加速 ESA**（`acowork.cn`，NS 为 `*.ns.atrustdns.com`）时，
> 让 `relay.acowork.cn` + `*.relay.acowork.cn` 走通 TLS SNI 路由，并把 certbot/acme.sh 的续期做成**定时自动**。
> 依据：[设计文档 24](../design/zh/24-cloud-relay-remote-access.md)（SNI 路由与 `gw_id_from_sni`）、
> [ADR-088](../adr/zh/ADR-088-cloud-hub-application-layer-remote-access.md)（Relay 为自托管 BYO 档）。
> 姊妹篇：[relay-selfhost-cn-deploy.md](./relay-selfhost-cn-deploy.md)（境内建站主体流程，DNS 在云解析）、
> [relay-ecs-cloudflare-deploy.md](./relay-ecs-cloudflare-deploy.md)（CF DNS）。
>
> **本文只替换「DNS 记录 + 证书签发与安装 + 定时续期」这三段**（另含 §6 的换域名与 unit 核对），其余
> （编译、收紧接入、换域名清理清单、综合故障排查）沿用
> [relay-selfhost-cn-deploy.md](./relay-selfhost-cn-deploy.md) §7、§8.1、§11、§14。

---

## 0. 先读这一节

### 0.1 适用前提

| 项 | 要求 |
|---|---|
| 域名 NS | 在 `*.ns.atrustdns.com`（= ESA 以 **NS 接入**方式托管；云解析页显示「未使用阿里云解析」即属此列） |
| ESA 接入 | 站点 `acowork.cn` 已添加；**下列记录必须能添加成功**（见 §1 的第一次验证） |
| ECS | 中国大陆、已备案、443/TCP 入站放行 |
| 使用性质 | 自用（不向他人提供接入/组网服务） |

### 0.2 三条硬约束（与姊妹篇一致，但第 1 条在 ESA 下更容易踩）

| # | 约束 | 原因 |
|---|---|---|
| 1 | `relay` 与 `*.relay` 的记录**代理状态必须是「仅 DNS」** | 开 ESA 代理 = 边缘终结 TLS、只回明文 HTTP；中继靠 **TLS SNI** 判定控制面还是设备隧道（[config.rs:66](../../core/acowork-relay/src/config.rs#L66)），SNI 到不了源站就路由失败 |
| 2 | 证书 SAN 必须同时含 `relay.acowork.cn` 与 `*.relay.acowork.cn` | 设备域是 `<gw-id>.relay.acowork.cn`（**两级**子域），`*.acowork.cn` 盖不住它 |
| 3 | `relay` 域名必须能解析到 ECS 公网 IP | 裸 IP 没有前缀空间，设备域永远匹配不上 |

### 0.3 为什么不能用 `acme.sh --dns dns_ali`

`dns_ali` 调的是**云解析 DNS**（alidns）的 API，写进的是云解析的区；而本域名的权威服务器是
ESA（`atrustdns`），云解析里的 `_acme-challenge` TXT 记录**永远不会被查询到**，验证必然失败并报
`No TXT record found at _acme-challenge...`。同理适用于 §1 的三条 A 记录：加在云解析里不生效。

两条可行路线：

| 路线 | 做法 | 代价 |
|---|---|---|
| **A（本文）** | NS 留在 ESA；A 记录加在 ESA；证书用 ESA 的 DNS API（或手动 DNS-01）签发 | 续期要自己管（§5 给自动化） |
| B（更省事） | NS 改回云解析 `dns13/dns14.hichina.com`，`dns_ali` 开箱即用；ESA 改成 CNAME 接入 | 迁移期要搬走 ESA 上现有记录（含 ESA 自动证书的 `_acme-challenge` CNAME 委派） |

> ESA 自带的「SSL/TLS 免费证书」**用不上**：它只给走 ESA 代理的域名发证书，而我们的记录是「仅 DNS」。

---

## 1. ESA DNS 记录

ESA 控制台 → 站点 `acowork.cn` → **DNS** → **记录** → 新增两条：

| 类型 | 主机记录 | 记录值 | 代理状态 |
|---|---|---|---|
| `A` | `relay` | `<ECS 公网 IP>` | **仅 DNS** |
| `A` | `*.relay` | `<ECS 公网 IP>` | **仅 DNS** |

> `*.relay` 这条就是「ESA 是否支持两级泛解析」的判定点。控制台拒绝说明路线 A 走不了，改走路线 B。

**验证**（等 1 分钟）：

```bash
dig +short relay.acowork.cn              # 期望：ECS 公网 IP
dig +short deadbeef.relay.acowork.cn     # 期望：同一个 IP
```

返回值必须是**直接是 ECS IP**，不能是 ESA 边缘节点 IP。

---

## 2. 装 acme.sh 与 aliyun CLI

```bash
# acme.sh（纯 shell，零依赖；装完自带每日 cron）
curl https://get.acme.sh | sh -s email=<你的邮箱>
source ~/.bashrc
~/.acme.sh/acme.sh --set-default-ca --server letsencrypt   # 国内连 ZeroSSL 常超时
# GitHub 不通：git clone https://gitee.com/neilpang/acme.sh.git && cd acme.sh && ./acme.sh --install -m <邮箱>

# aliyun CLI（只有走 §3.1 的自动路线才需要）
/bin/bash -c "$(curl -fsSL https://aliyuncli.alicdn.com/install.sh)"
aliyun version
```

**RAM 权限**（走自动路线时）：单独建一个 RAM 子用户，只授 `AliyunESAFullAccess`，
并给到 `esa:ListSites` / `esa:ListRecords` / `esa:CreateRecord` / `esa:DeleteRecord` 内的最小集合。
**不要用主账号 AccessKey。**

**验证**：

```bash
~/.acme.sh/acme.sh --version
aliyun esa ListSites --output json | head -20     # 能看到 acowork.cn 及它的 SiteId
```

---

## 3. 首次签发通配符证书

### 3.1 路线 A1：ESA DNS API（推荐，全自动，续期复用同一条命令）

写一个 acme.sh 的 dnsapi hook（ESA 没有官方插件）。**签发用户非 root 时**（§4.2 那种情形），
把下面 `esa.env` 的路径换成该用户的目录（例如 `~/esa/esa.env`，同样 `chmod 600`），hook 里的
`. /etc/acowork-relay/esa.env` 那行跟着改 —— `--cron` 以签发用户身份跑，读不到凭据就静默失败：

```bash
sudo install -d -m 0750 /etc/acowork-relay
sudo tee /etc/acowork-relay/esa.env >/dev/null <<'ENV'
ALIBABA_CLOUD_ACCESS_KEY_ID=<RAM 子用户的 AK>
ALIBABA_CLOUD_ACCESS_KEY_SECRET=<RAM 子用户的 SK>
ESA_SITE_ID=<aliyun esa ListSites 拿到的 SiteId>
ENV
sudo chmod 600 /etc/acowork-relay/esa.env

cat > ~/.acme.sh/dnsapi/dns_esa.sh <<'SH'
#!/usr/bin/env sh
# acme.sh DNS-01 hook for zones whose DNS is hosted by Alibaba Cloud ESA
# (NS on *.atrustdns.com). Needs: aliyun CLI on PATH + /etc/acowork-relay/esa.env
# NOTE: flag names follow `aliyun esa CreateRecord --help` — if the CLI rejects a
# flag, that command's own `--help` is the source of truth, not this file.

dns_esa_add() { _esa_record create "$1" "$2"; }
dns_esa_rm()  { _esa_record delete "$1" "$2"; }

_esa_record() {
  . /etc/acowork-relay/esa.env
  export ALIBABA_CLOUD_ACCESS_KEY_ID ALIBABA_CLOUD_ACCESS_KEY_SECRET
  if [ "$1" = create ]; then
    aliyun esa CreateRecord --SiteId "$ESA_SITE_ID" --RecordName "$2" \
      --Type TXT --Data "{\"value\":\"$3\"}" --Proxied false --Ttl 60
  else
    # 泛域名场景下同名 _acme-challenge 会有多条 TXT，必须按值匹配删除。
    aliyun esa ListRecords --SiteId "$ESA_SITE_ID" --RecordName "$2" --Type TXT \
      | python3 -c '
import json,sys
want=sys.argv[1]
d=json.load(sys.stdin)
for r in (d.get("Records") or d.get("Data",{}).get("Records") or []):
    if (r.get("Data") or {}).get("Value")==want: print(r["RecordId"])' "$3" \
      | while read -r id; do aliyun esa DeleteRecord --RecordId "$id"; done
  fi
}
SH
chmod +x ~/.acme.sh/dnsapi/dns_esa.sh
```

签发：

```bash
~/.acme.sh/acme.sh --issue --dns dns_esa -d relay.acowork.cn -d '*.relay.acowork.cn' --dnssleep 120
```

`'*.relay.acowork.cn'` 的引号不能省（否则被 shell 展开成文件名）。国内 DNS 同步慢就加大 `--dnssleep`。

**验证**：

```bash
~/.acme.sh/acme.sh --list
echo | openssl x509 -in ~/.acme.sh/relay.acowork.cn/fullchain.cer -noout -text \
  | grep -A1 "Alternative Name"
# 期望：DNS:relay.acowork.cn, DNS:*.relay.acowork.cn —— 两个都要有
```

### 3.2 路线 A2：没有 AccessKey 时手动 DNS-01

```bash
~/.acme.sh/acme.sh --issue --dns -d relay.acowork.cn -d '*.relay.acowork.cn' \
  --yes-I-know-dns-manual-mode-enough-go-ahead-please
```

命令会打印 TXT 值：在 ESA 记录表里给主机记录 `_acme-challenge.relay` 加 **两条** TXT
（同一主机记录、两个值，对应根域与泛域两次验证），**仅 DNS**，等解析生效后：

```bash
~/.acme.sh/acme.sh --renew -d relay.acowork.cn \
  --yes-I-know-dns-manual-mode-enough-go-ahead-please
```

手动模式 **不支持自动续期** —— 续期按 §5.3 的提醒 timer 走人工。

---

## 4. 安装证书到 unit 期望的路径

> **先确定签发用户。** `~/.acme.sh/acme.sh --list` 能列出 `relay.acowork.cn` 的那个用户就是它，
> 续期 cron（`crontab -l | grep acme`）也挂在同一个用户名下。**acme.sh 不接受 `sudo acme.sh`**
> （它会直接拒绝并让你去读 sudo wiki），所以「签发用户」与「`--install-cert` 的调用用户」必须一致；
> 两个方案按签发用户是谁挑一个。

### 4.1 签发用户 = root（最简）

```bash
DOMAIN=relay.acowork.cn
install -d -m 0755 /etc/letsencrypt/live/$DOMAIN

/root/.acme.sh/acme.sh --install-cert -d $DOMAIN \
  --key-file       /etc/letsencrypt/live/$DOMAIN/privkey.pem \
  --fullchain-file /etc/letsencrypt/live/$DOMAIN/fullchain.pem \
  --reloadcmd      "/etc/acowork-relay/reload-cert.sh"

# relay 以非 root 的 acowork-relay 运行，读不到私钥就起不来
chown -R acowork-relay:acowork-relay /etc/letsencrypt/live/$DOMAIN
chmod 750 /etc/letsencrypt/live/$DOMAIN
chmod 640 /etc/letsencrypt/live/$DOMAIN/privkey.pem
chmod 644 /etc/letsencrypt/live/$DOMAIN/fullchain.pem
chmod 755 /etc/letsencrypt /etc/letsencrypt/live
```

`--reloadcmd` 指向的重启脚本（续期后中继不热加载证书，**必须重启**）：

```bash
tee /etc/acowork-relay/reload-cert.sh >/dev/null <<'SH'
#!/bin/sh
set -e
D=/etc/letsencrypt/live/relay.acowork.cn
chown -R acowork-relay:acowork-relay "$D"
chmod 750 "$D"; chmod 640 "$D/privkey.pem"; chmod 644 "$D/fullchain.pem"
systemctl restart acowork-relay
logger -t acowork-relay-cert "cert installed, relay restarted"
SH
chmod 0750 /etc/acowork-relay/reload-cert.sh
```

### 4.2 签发用户非 root（如 `nicholas`）：staging 目录 + 一条 sudoers

非 root 用户写不了 `/etc`，而重启服务又必须 root —— 拆成「用户落盘到自家目录 + root 脚本搬运」：

```bash
# ① 签发用户执行：证书落到自己的目录（不用 sudo）
mkdir -p ~/relay-certs
DOMAIN=relay.acowork.cn
~/.acme.sh/acme.sh --install-cert -d $DOMAIN \
  --key-file       $HOME/relay-certs/privkey.pem \
  --fullchain-file $HOME/relay-certs/fullchain.pem \
  --reloadcmd      "sudo /etc/acowork-relay/reload-cert.sh"
```

```bash
# ② root 的搬运脚本：搬到 unit 期望的路径 + 修权限 + 重启
sudo tee /etc/acowork-relay/reload-cert.sh >/dev/null <<'SH'
#!/bin/sh
set -e
S=/home/nicholas/relay-certs
D=/etc/letsencrypt/live/relay.acowork.cn
install -d -m 0755 "$D"
install -o acowork-relay -g acowork-relay -m 640 "$S/privkey.pem"   "$D/privkey.pem"
install -o acowork-relay -g acowork-relay -m 644 "$S/fullchain.pem" "$D/fullchain.pem"
systemctl restart acowork-relay
logger -t acowork-relay-cert "cert installed, relay restarted"
SH
sudo chmod 0750 /etc/acowork-relay/reload-cert.sh
sudo chmod 755 /etc/letsencrypt /etc/letsencrypt/live 2>/dev/null || true

# ③ 只放行这一个脚本（cron 没有 tty，必须 NOPASSWD）
echo 'nicholas ALL=(root) NOPASSWD: /etc/acowork-relay/reload-cert.sh' \
  | sudo tee /etc/sudoers.d/acowork-relay-cert
sudo chmod 440 /etc/sudoers.d/acowork-relay-cert
sudo visudo -c

# ④ 手动触发一次搬运（等价于 --install-cert 的 reloadcmd）
sudo /etc/acowork-relay/reload-cert.sh
```

**验证**（这一条不过，服务一定起不来）：

```bash
sudo -u acowork-relay head -c 1 /etc/letsencrypt/live/relay.acowork.cn/privkey.pem && echo "← privkey OK"
sudo -u acowork-relay head -c 1 /etc/letsencrypt/live/relay.acowork.cn/fullchain.pem && echo "← fullchain OK"
```

---

## 5. 定时续期

### 5.1 定时任务本体

`acme.sh` 安装时已写入每日 cron（`crontab -l | grep acme`）——**它挂在签发用户名下**，
续期全程以该用户身份跑，所以 §4.2 那条 sudoers 免密放行是必要的（cron 里没有 tty 可以输密码）。
它每天跑一次 `--cron`：

- **路线 A1**（§3.1）：`--cron` 会用 `dns_esa` hook 自动写 TXT → 验证 → 换证 → 执行 §4 记下的 `--reloadcmd`。
  不需要额外定时器。
- **路线 A2**（§3.2 手动模式）：`--cron` 无法续期，换证那天必须人工。用 §5.3 的提醒兜底。

**验证 cron 存在且续期路径真的通**（只看 `--renew` 输出 `Skipping. Next renewal time is ...` 不算数 ——
那句话只证明判断逻辑在跑，不代表续期能自动完成）：

```bash
crontab -l | grep acme.sh
grep Le_Webroot ~/.acme.sh/<域名>_ecc/<域名>.conf   # ← 这条才是判定：dns_esa = 自动；dns = 手动，cron 续不了
~/.acme.sh/acme.sh --list                           # Renew/Expiry 两列确认时间
```

> ECC 证书的 acme.sh 目录是 `<域名>_ecc/`（RSA 才是 `<域名>/`）。`Le_Webroot='dns'` 就是 §3.2 手动模式的标记：
> 到 `Renew` 那天 `--cron` 会失败，必须人工重签 —— 要么按 §5.3 靠提醒，要么补一遍 §3.1 的 hook
> （换验证方式后用 `--issue --dns dns_esa ... --force` 重签一次，`Le_Webroot` 会改成 `dns_esa`，此后 cron 生效；
> 重签后要再跑一次 `--install-cert` 把新证书搬过去）。

> 不要用 `--force-renewal` 硬试：Let's Encrypt 对同一域名集合有签发限流（5 次/周）。

### 5.2 证书到期监控（两条路线都要）

```bash
sudo tee /etc/systemd/system/relay-cert-expiry.service >/dev/null <<'UNIT'
[Unit]
Description=Warn when the relay TLS certificate is close to expiry
[Service]
Type=oneshot
ExecStart=/bin/sh -c 'e=$(openssl x509 -in /etc/letsencrypt/live/relay.acowork.cn/fullchain.pem -noout -enddate | cut -d= -f2); d=$(( ($(date -d "$e" +%s) - $(date +%s)) / 86400 )); echo "relay cert expires in $d days"; [ $d -gt 20 ]'
UNIT

sudo tee /etc/systemd/system/relay-cert-expiry.timer >/dev/null <<'UNIT'
[Unit]
Description=Daily relay certificate expiry check
[Timer]
OnCalendar=*-*-* 09:00:00
Persistent=true
[Install]
WantedBy=timers.target
UNIT

sudo systemctl daemon-reload && sudo systemctl enable --now relay-cert-expiry.timer
```

到期 20 天内 `systemctl status relay-cert-expiry.service` 会变成 failed 并在 `journalctl` 留下天数——
这就是「该去换证了」的信号。路线 A2 靠它提醒，路线 A1 靠它兜底（cron 挂了你能发现）。

### 5.3 验证

```bash
systemctl list-timers relay-cert-expiry.timer
journalctl -t acowork-relay-cert --since "-7 days" --no-pager   # 最近一次换证 + 重启的记录
```

---

## 6. 改 systemd unit 的域名并重启

把 unit 里 4 处域名换成 `acowork.cn`（`--service-domain`、`--device-domain-suffix`、
`--tls-cert`、`--tls-key`）：

```bash
sudo sed -i 's/acowork\.ai/acowork\.cn/g' /etc/systemd/system/acowork-relay.service
sudo grep -E 'listen|service-domain|device-domain-suffix|tls-cert|tls-key' \
  /etc/systemd/system/acowork-relay.service
sudo systemctl cat acowork-relay | grep -n ExecStart      # 看有没有 drop-in 覆盖这些参数
sudo systemctl daemon-reload && sudo systemctl restart acowork-relay
```

**必须核对生效的是哪条命令行** —— 改了主 unit 但 `systemctl is-active` 也显示 `active`、`curl /health`
却 `Connection refused`，就是这一步没核：

```bash
systemctl show acowork-relay -p ExecStart --value
sudo ss -tlnp | grep :443                        # 期望 0.0.0.0:443；别的端口（如历史上的 51820）= 没起对
sudo journalctl -u acowork-relay -n 30 --no-pager
```

- `/etc/systemd/system/acowork-relay.service.d/*.conf` 里的 `ExecStart=` 会**整条覆盖**主 unit（常见形态只是
  加 `RUST_LOG`，无害；但也可能整条重写 `ExecStart`，那主 unit 的域名 sed 就白做了）。
- `--listen` 必须是 `0.0.0.0:443`：Desktop 的中继地址是隐式 443。

`/var/lib/acowork-relay` **不要动**：设备库 `<data-dir>/devices.json`（gw-id → Ed25519 公钥）在里面，换域名不掉设备。
收紧接入（`--admin-token` / `--require-registration`）见姊妹篇 §8.1，旧域名的清理见姊妹篇 §14。

---

## 7. 端到端验证

```bash
curl -sS https://relay.acowork.cn/health              # 期望：ok
curl -s -o /dev/null -w '%{http_code}\n' \
  https://deadbeef.relay.acowork.cn/health            # 期望：502（DEVICE_OFFLINE，证明 SNI 路由通了）
echo | openssl s_client -connect relay.acowork.cn:443 -servername relay.acowork.cn 2>/dev/null \
  | openssl x509 -noout -text | grep -A1 "Alternative Name"
# 期望：DNS:relay.acowork.cn, DNS:*.relay.acowork.cn
```

接着两侧地址跟着换：

- Gateway：`~/.acowork/acowork-gateway/config/gateway.toml` → `[relay] url = "wss://relay.acowork.cn/tunnel"`，重启后
  `/api/relay/status` 应为 `connected:true`，**gw_id 不变**。
- Desktop：设置 → 网关 → 中继，地址填 `https://<gw-id>.relay.acowork.cn`。

> 这一轮的实际顺序：relay 换域名 → Gateway 换 url（gw_id **可能**因为 `relay_identity.json` 重建而变）→
> 让新 gw_id 完成一次 TOFU 登记 → **之后**才加 `--require-registration`。姐妹篇 §8.1 有完整顺序与自检命令。

---

## 8. 排查表

| 症状 | 原因 | 处理 |
|---|---|---|
| 云解析加记录不生效 / 页面提示「未使用阿里云解析」 | 域名 NS 在 ESA（atrustdns），云解析不是权威 | 记录加在 ESA（§1） |
| `No TXT record found at _acme-challenge.relay` | 用 `dns_ali` 写进了云解析；或 TXT 还没同步 | 改用 `dns_esa`（§3.1）；或加大 `--dnssleep` |
| `InvalidRecordNameSuffix`（ESA API） | 记录名后缀不属于该站点（拼错/少一级） | `RecordName` 要写完整 FQDN：`_acme-challenge.relay.acowork.cn` |
| 签发出来 SAN 只有 `relay.acowork.cn` | 漏了 `-d '*.relay.acowork.cn'` | 重签，两个 `-d` 都写 |
| 设备域报 TLS 错误而非 502 | 泛解析没配 / 证书缺 `*.relay.acowork.cn` | 回 §1 与 §3.1 两条验证 |
| `/health` 超时但 `dig` 正常 | 记录被开了 ESA 代理（橙云） | 两条记录改「仅 DNS」 |
| `Connection refused` + `is-active` 却是 `active` | 监听没在 443（旧配置 51820），或 drop-in 覆盖了 `ExecStart` | `ss -tlnp \| grep :443`、`systemctl show acowork-relay -p ExecStart --value`，回 §6 |
| 证书已换但服务仍起不来，日志 `Permission denied (os error 13)` | `/etc/letsencrypt/live/<域名>/` 属主不是 `acowork-relay` | §4 的搬运脚本（4.2）或权限四连（4.1） |
| 管理 API 返回 401 | `/etc/acowork-relay/env` 没加载或 `--admin-token` 没插进 unit | `systemctl show acowork-relay -p ExecStart --value` 看参数在不在 |
| 续期后仍是旧证书 | 没有 `--reloadcmd`，或 reload 脚本没权限 | §4 的 `--install-cert` 重装一次；`journalctl -t acowork-relay-cert` |
| `aliyun: command not found`（在 acme.sh 里） | cron 的 PATH 不含 `/usr/local/bin` | hook 里用绝对路径 `/usr/local/bin/aliyun`，或装到 `/usr/bin` |

---

## 附 · 与「云解析 DNS」路线的取舍

| | 路线 A（本文） | 路线 B（NS 回云解析） |
|---|---|---|
| 改 DNS | 加 2 条记录 | 改 NS + 迁走 ESA 上现有记录（含 `_acme-challenge` CNAME 委派） |
| 签发 | 自写 `dns_esa` hook，或手动 DNS-01 | `--dns dns_ali` 开箱即用 |
| 续期 | 自动（需 RAM AK + aliyun CLI）或人工 | 全自动 |
| ESA 能力 | 继续可用（仅 DNS 的记录不经 ESA 代理） | ESA 站点改 CNAME 接入后仍可用 |
