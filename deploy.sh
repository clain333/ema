#!/usr/bin/env bash
# 重新部署当前项目：用当前源码重新构建 release 并重启 EMA 服务。
#
# 用法:
#   bash deploy.sh            # 交互确认后构建并重启
#   bash deploy.sh --yes      # 跳过确认（非交互环境必须加）
#   bash deploy.sh --help
#
# 说明:
#   - 先构建成功才会停止旧服务；构建失败不会影响正在运行的服务。
#   - 只操作 pid 文件 / 监听目标端口的 ema 进程，不会影响其它端口（如 3100 验证实例）。
#   - 不执行任何 git 操作，不会改动工作区未提交的修改。
#   - 不会删除/覆盖数据库（release 下数据库位于可执行文件目录：target/release/ema.db、ema-config.db）。
#   - 日志追加写入 ema.log（不会截断旧日志）。

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="$ROOT/target/release/ema"
PID_FILE="$ROOT/pid"
LOG_FILE="$ROOT/ema.log"
BUILD_LOG="$ROOT/target/tmp/deploy-build.log"
TMP_BUILD_DIR="$ROOT/target/tmp"

ASSUME_YES=0
for arg in "$@"; do
  case "$arg" in
    -y|--yes) ASSUME_YES=1 ;;
    -h|--help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "未知参数: $arg（可用: --yes, --help）" >&2; exit 2 ;;
  esac
done

log()  { printf '[deploy] %s\n' "$*"; }
warn() { printf '[deploy] 警告: %s\n' "$*" >&2; }
die()  { printf '[deploy] 错误: %s\n' "$*" >&2; exit 1; }

command -v cargo >/dev/null 2>&1 || die "找不到 cargo，无法构建"
command -v curl  >/dev/null 2>&1 || die "找不到 curl，无法做健康检查"
command -v ss    >/dev/null 2>&1 || die "找不到 ss，无法检查端口"

# ---- 读取监听地址/端口（与二进制同目录的 ema-config.db，默认 127.0.0.1:3000）----
read -r HOST PORT < <(if command -v python3 >/dev/null 2>&1; then python3 - "$ROOT/target/release/ema-config.db" <<'PY'
import json, sqlite3, sys, os
host, port = "127.0.0.1", "3000"
db = sys.argv[1]
if os.path.exists(db):
    try:
        c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        for k, v in c.execute("select key, value from config where scope='global' and project_id='' and key in ('web.host','web.port')"):
            if k == "web.host":
                try: host = json.loads(v) or host
                except Exception: host = v.strip('"') or host
            elif k == "web.port":
                try: port = str(int(json.loads(v)))
                except Exception: port = str(v).strip('"')
        c.close()
    except Exception as e:
        print(f"read config failed: {e}", file=sys.stderr)
print(host, port)
PY
else echo "127.0.0.1 3000"; fi) || true
[[ -n "${HOST:-}" && -n "${PORT:-}" ]] || { HOST="127.0.0.1"; PORT="3000"; }
case "$HOST" in 0.0.0.0|"::"|"[::]") CHECK_HOST="127.0.0.1" ;; *) CHECK_HOST="$HOST" ;; esac
HEALTH_URL="http://${CHECK_HOST}:${PORT}/api/health"
log "项目目录: $ROOT"
log "目标服务: ${HOST}:${PORT}（健康检查 $HEALTH_URL）"

# ---- 判断 PID 是否为本项目的 ema 进程 ----
pid_is_ema() {
  local pid="$1"
  [[ "$pid" =~ ^[0-9]+$ ]] || return 1
  [[ -d "/proc/$pid" ]] || return 1
  # 已退出的僵尸进程不算存活
  local state
  state="$(awk '{print $3}' "/proc/$pid/stat" 2>/dev/null || echo 'Z')"
  [[ "$state" == "Z" ]] && return 1
  local cmdline exe
  cmdline="$(tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null || true)"
  exe="$(readlink "/proc/$pid/exe" 2>/dev/null || true)"
  [[ "$cmdline" == *ema* ]] || [[ "$exe" == *ema* ]] || return 1
  # 必须是本项目的二进制（运行中的旧进程 exe 可能显示为 ".../ema (deleted)"）
  if [[ "$exe" == "$BIN"* ]]; then return 0; fi
  # 兜底：cwd 必须为项目根，或 cmdline 指向本项目的 release 二进制
  local cwd
  cwd="$(readlink "/proc/$pid/cwd" 2>/dev/null || true)"
  [[ "$cwd" == "$ROOT" ]] && return 0
  [[ "$cmdline" == *"$ROOT/target/release/ema"* ]] && return 0
  [[ "$cmdline" == *"./target/release/ema"* && "$cwd" == "$ROOT" ]] && return 0
  return 1
}

port_pids() {
  ss -ltnpH "sport = :$PORT" 2>/dev/null | grep -o 'pid=[0-9]*' | cut -d= -f2 | sort -u || true
}

port_listening() {
  [[ -n "$(ss -ltnH "sport = :$PORT" 2>/dev/null)" ]]
}

# ---- 定位旧进程 ----
OLD_PID=""
if [[ -f "$PID_FILE" ]]; then
  cand="$(tr -dc '0-9' < "$PID_FILE" || true)"
  if [[ -n "$cand" ]] && pid_is_ema "$cand"; then
    if port_pids | grep -qx "$cand"; then
      OLD_PID="$cand"
    else
      warn "pid 文件中的进程 $cand 未监听 ${PORT}，忽略该 pid 文件"
    fi
  else
    warn "pid 文件中的 pid（$cand）不是本项目的 ema 进程，忽略"
  fi
fi

if [[ -z "$OLD_PID" ]]; then
  while read -r p; do
    [[ -n "$p" ]] || continue
    if pid_is_ema "$p"; then
      OLD_PID="$p"
      break
    else
      die "端口 ${PORT} 被非本项目进程占用（pid=$p: $(tr '\0' ' ' < /proc/$p/cmdline 2>/dev/null || echo '?')），拒绝继续"
    fi
  done < <(port_pids)
fi

if [[ -n "$OLD_PID" ]]; then
  OLD_EXE="$(readlink "/proc/$OLD_PID/exe" 2>/dev/null || echo '?')"
  log "当前运行中的服务: pid=$OLD_PID exe=$OLD_EXE"
else
  log "当前未发现运行中的 EMA 服务（端口 ${PORT} 空闲）"
fi

# ---- 确认 ----
if [[ "$ASSUME_YES" -ne 1 ]]; then
  if [[ -t 0 ]]; then
    echo
    echo "即将重新构建并重启 ${HOST}:${PORT} 的 EMA 服务。"
    echo "重启会中断正在运行中的会话/任务${OLD_PID:+（当前 pid $OLD_PID）}，但不会改动数据库与工作区文件。"
    read -r -p "继续？[y/N] " ans
    case "$ans" in y|Y|yes|YES) ;; *) echo "已取消。"; exit 0 ;; esac
  else
    die "非交互环境请使用 --yes 确认执行"
  fi
fi

# ---- 构建（失败则不动旧服务）----
mkdir -p "$TMP_BUILD_DIR"
log "开始构建: TMPDIR=$TMP_BUILD_DIR cargo build --release"
BUILD_START="$(date +%s)"
if ! (cd "$ROOT" && TMPDIR="$TMP_BUILD_DIR" cargo build --release) >"$BUILD_LOG" 2>&1; then
  echo "----- 构建日志末尾 -----" >&2
  tail -n 40 "$BUILD_LOG" >&2 || true
  die "构建失败，旧服务保持运行未重启（完整日志: $BUILD_LOG）"
fi
log "构建完成，用时 $(( $(date +%s) - BUILD_START ))s（完整日志: $BUILD_LOG）"
[[ -x "$BIN" ]] || die "构建后找不到可执行文件: $BIN"
if [[ "$(stat -c %Y "$BIN")" -lt "$BUILD_START" ]]; then
  log "源码无变化，cargo 未重新链接二进制"
fi
log "新二进制: $BIN（$(stat -c '%s 字节, mtime %y' "$BIN")）"

# ---- 停止旧进程 ----
stop_pid() {
  local pid="$1"
  log "停止旧服务 pid=$pid（TERM）"
  kill -TERM "$pid" 2>/dev/null || true
  for _ in $(seq 1 20); do
    if ! kill -0 "$pid" 2>/dev/null; then return 0; fi
    sleep 0.5
  done
  warn "pid=$pid 10 秒内未退出，发送 KILL"
  kill -KILL "$pid" 2>/dev/null || true
  for _ in $(seq 1 10); do
    kill -0 "$pid" 2>/dev/null || return 0
    sleep 0.5
  done
  return 1
}

if [[ -n "$OLD_PID" ]]; then
  stop_pid "$OLD_PID" || die "无法停止旧进程 pid=$OLD_PID"
  # 若还有其它监听该端口的本项目进程，一并停止；非本项目进程则中止
  while read -r p; do
    [[ -n "$p" ]] || continue
    if pid_is_ema "$p"; then
      stop_pid "$p" || die "无法停止残留进程 pid=$p"
    else
      die "端口 ${PORT} 被非本项目进程占用（pid=$p），中止启动"
    fi
  done < <(port_pids)
  for _ in $(seq 1 20); do port_listening || break; sleep 0.5; done
  port_listening && die "端口 ${PORT} 仍被占用，无法启动新服务"
  log "旧服务已停止，端口 ${PORT} 已释放"
else
  if port_listening; then
    die "端口 ${PORT} 已被占用，无法启动新服务"
  fi
fi

# ---- 启动新服务 ----
cd "$ROOT"
log "启动新服务: nohup $BIN >> $LOG_FILE 2>&1"
nohup "$BIN" >> "$LOG_FILE" 2>&1 < /dev/null &
NEW_PID=$!
echo "$NEW_PID" > "$PID_FILE"
log "新进程 pid=$NEW_PID，已写入 $PID_FILE"

# ---- 健康检查 ----
OK=0
for i in $(seq 1 30); do
  if ! kill -0 "$NEW_PID" 2>/dev/null; then
    break
  fi
  body="$(curl -fsS -m 2 "$HEALTH_URL" 2>/dev/null || true)"
  if [[ "$body" == *'"ok":true'* ]]; then
    OK=1
    break
  fi
  sleep 1
done

if [[ "$OK" -ne 1 ]]; then
  echo "----- 服务日志末尾 -----" >&2
  tail -n 30 "$LOG_FILE" >&2 || true
  if kill -0 "$NEW_PID" 2>/dev/null; then
    die "新服务已启动（pid=$NEW_PID）但健康检查未通过（$HEALTH_URL）"
  else
    die "新服务启动失败，进程已退出（见上方日志）"
  fi
fi

LISTEN_PIDS="$(port_pids | tr '\n' ' ' | sed 's/ $//')"
if ! port_pids | grep -qx "$NEW_PID"; then
  warn "监听 ${PORT} 的进程不是 pid=$NEW_PID（实际: ${LISTEN_PIDS:-无}）"
  if [[ -n "$LISTEN_PIDS" ]]; then
    NEW_PID="$LISTEN_PIDS"
    echo "$NEW_PID" > "$PID_FILE"
    log "已按实际监听进程更新 $PID_FILE: $NEW_PID"
  fi
fi
NEW_EXE="$(readlink "/proc/$NEW_PID/exe" 2>/dev/null || echo '?')"
if [[ "$NEW_EXE" != "$BIN" ]]; then
  warn "新进程 exe 路径异常: $NEW_EXE（期望 $BIN）"
fi

echo
log "部署完成 ✔"
log "  旧 PID: ${OLD_PID:-无}  ->  新 PID: $NEW_PID"
log "  地址: http://${CHECK_HOST}:${PORT}/"
log "  健康检查: $(curl -fsS -m 2 "$HEALTH_URL" 2>/dev/null || echo '失败')"
log "  监听: $(ss -ltnpH "sport = :$PORT" 2>/dev/null | sed 's/^ *//' || true)"
log "  日志: $LOG_FILE（tail -f 查看）"
log "  数据库: $ROOT/target/release/ema.db 与 ema-config.db（未改动）"
