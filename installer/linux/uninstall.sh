#!/bin/sh
# Mynux Linux 卸载引导：按 install.sh 写入的 manifest 干净卸载。
# 只移除安装器记录的文件、桌面条目和 PATH 托管块；不触碰用户项目目录。
#
# 用法：
#   ./uninstall.sh [--scope user|system] [--prefix DIR] [--yes]
#
# 不指定 prefix 时依次尝试 user 范围 ~/.local、system 范围 /usr/local。

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
# installed 副本不能一边被 bash 占用一边删除所在目录（部分文件系统会留下
# 临时占位项）。先从临时副本 re-exec，原脚本文件描述符随 exec 关闭。
if [ -n "${MYNUX_UNINSTALL_REEXEC:-}" ] && [ "$SCRIPT_DIR" = "$MYNUX_UNINSTALL_REEXEC" ]; then
  trap 'rm -rf "$MYNUX_UNINSTALL_REEXEC" 2>/dev/null || true' EXIT
elif [ -z "${MYNUX_UNINSTALL_REEXEC:-}" ]; then
  case "$SCRIPT_DIR" in
    */share/mynux/installer/linux)
      TMP_SELF=$(mktemp -d "${TMPDIR:-/tmp}/mynux-uninstall-XXXXXX")
      cp "$SCRIPT_DIR/uninstall.sh" "$SCRIPT_DIR/install_common.sh" "$TMP_SELF/"
      exec env MYNUX_UNINSTALL_REEXEC="$TMP_SELF" bash "$TMP_SELF/uninstall.sh" "$@"
      ;;
  esac
fi
# shellcheck source=install_common.sh
. "$SCRIPT_DIR/install_common.sh"

SCOPE=""
PREFIX=""
ASSUME_YES=0

while [ $# -gt 0 ]; do
  case "$1" in
    --scope) SCOPE="$2"; shift 2 ;;
    --prefix) PREFIX="$2"; shift 2 ;;
    --yes) ASSUME_YES=1; shift ;;
    -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
    *) die "未知参数: $1" ;;
  esac
done

# 定位 manifest
find_manifest() {
  if [ -n "$PREFIX" ]; then
    printf '%s/manifest.txt' "$(data_dir "$PREFIX")"
    return
  fi
  if [ "$SCOPE" = "system" ]; then
    candidates="$(data_dir /usr/local)/manifest.txt"
  elif [ "$SCOPE" = "user" ]; then
    candidates="$(data_dir "${HOME}/.local")/manifest.txt"
  else
    candidates="$(data_dir "${HOME}/.local")/manifest.txt $(data_dir /usr/local)/manifest.txt"
  fi
  for candidate in $candidates; do
    if [ -f "$candidate" ]; then
      printf '%s' "$candidate"; return
    fi
  done
  return 1
}

MANIFEST=$(find_manifest || true)
if [ -z "$MANIFEST" ] || [ ! -f "$MANIFEST" ]; then
  log "未找到 Mynux 安装清单，可能已卸载。"
  exit 0
fi
DATA_DIR=$(dirname "$MANIFEST")
PREFIX=$(cd "$DATA_DIR/../.." && pwd)
# 用户可能正位于安装树内执行卸载；先切出，避免 cwd 阻止空目录回收。
cd /

if [ "$ASSUME_YES" -ne 1 ]; then
  printf '将依据清单卸载 %s，是否继续？[y/N] ' "$MANIFEST"
  read -r answer
  case "$answer" in y|Y|yes|YES) ;; *) log "已取消。"; exit 0 ;; esac
fi

# 从清单读取各类条目
FILES=$(sed -n 's/^file //p' "$MANIFEST")
DESKTOPS=$(sed -n 's/^desktop //p' "$MANIFEST")
RCS=$(sed -n 's/^rc //p' "$MANIFEST")

# 1) 移除托管 PATH 块（只删标记块，保留其余 shell 配置）
strip_managed_block() {
  rc="$1"
  [ -f "$rc" ] || return 0
  awk -v b="$MYNUX_MARK_BEGIN" -v e="$MYNUX_MARK_END" '
    $0 == b {skip=1}
    !skip {print}
    $0 == e {skip=0}
  ' "$rc" > "$rc.tmp" && mv "$rc.tmp" "$rc"
  log "已移除 $rc 中的 Mynux PATH 托管块。"
}
printf '%s\n' "$RCS" | while IFS= read -r rc; do
  if [ -n "$rc" ]; then strip_managed_block "$rc"; fi
done

# 2) 移除清单记录的文件
printf '%s\n' "$FILES" | while IFS= read -r f; do
  if [ -n "$f" ] && [ -f "$f" ]; then rm -f "$f"; fi
done

# 3) 移除桌面条目
printf '%s\n' "$DESKTOPS" | while IFS= read -r d; do
  if [ -n "$d" ] && [ -f "$d" ]; then rm -f "$d"; fi
done

# 4) 移除 manifest 自身（卸载记录，不属于用户数据）
rm -f "$MANIFEST"

# 5) 清理空目录（仅安装器创建的目录；自底向上删除空目录，非空目录保留）
for bin in mynux mynuxc mynux-perf mynux-bench; do
  rm -f "$PREFIX/bin/$bin"
done
find "$DATA_DIR" -type d -depth | while IFS= read -r dir; do
  rmdir "$dir" 2>/dev/null || true
done
rmdir "$PREFIX/bin" 2>/dev/null || true
rmdir "$PREFIX/share" 2>/dev/null || true
rmdir "$PREFIX" 2>/dev/null || true

log "卸载完成。用户自己的项目文件未被改动。"
