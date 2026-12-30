# Mynux Linux 安装/卸载共享公共函数（被 install.sh、uninstall.sh 引用）。
# 不硬编码 Kali 或任何特定发行版路径；user 范围默认落在 $HOME/.local，
# system 范围默认落在 /usr/local，可用 --prefix 覆盖。

MYNUX_MARK_BEGIN='# >>> Mynux managed block (do not edit by hand)'
MYNUX_MARK_END='# <<< Mynux managed block'

log() { printf '[mynux] %s\n' "$*"; }
warn() { printf '[mynux] 警告: %s\n' "$*" >&2; }
die() { printf '[mynux] 错误: %s\n' "$*" >&2; exit 1; }

# 解析 scope -> 前缀目录；不触碰任何发行版专属路径。
default_prefix() {
  scope="$1"
  if [ "$scope" = "system" ]; then
    printf '%s' /usr/local
  else
    printf '%s' "${HOME}/.local"
  fi
}

# system 范围要求 root；user 范围不需要 root。
require_scope_root() {
  scope="$1"
  if [ "$scope" = "system" ] && [ "$(id -u)" -ne 0 ]; then
    die "system 范围安装需要 root；请改用 --scope user，或在 root/sudo 下运行。"
  fi
}

data_dir() { printf '%s/share/mynux' "$1"; }
desktop_dir() {
  scope="$1"
  if [ "$scope" = "system" ]; then
    printf '%s/share/applications' /usr/local
  else
    printf '%s' "${XDG_DATA_HOME:-${HOME}/.local/share}/applications"
  fi
}

# 从发布 tarball 解包后的 staging 目录中定位顶层目录。
locate_stage_root() {
  extracted="$1"
  first=$(find "$extracted" -mindepth 1 -maxdepth 1 -type d | head -n 1)
  if [ -f "$extracted/mynux" ]; then
    printf '%s' "$extracted"
  elif [ -n "$first" ] && [ -f "$first/mynux" ]; then
    printf '%s' "$first"
  else
    die "发布包内未找到 mynux 可执行文件，staging 结构不符。"
  fi
}

# 安装前 staging 自检：关键文件存在、Linux 可执行位置位、app/ 已入包（I18 门禁）。
verify_stage() {
  stage="$1"
  missing=""
  for rel in mynux mynuxc app/main.mynux app/utils.mynux; do
    [ -f "$stage/$rel" ] || missing="$missing $rel"
  done
  if [ -n "$missing" ]; then
    die "发布包缺少关键条目:$missing（I18 自检未通过，拒绝安装）。"
  fi
  for rel in mynux mynuxc; do
    [ -x "$stage/$rel" ] || die "$rel 缺少可执行位。"
  done
}
