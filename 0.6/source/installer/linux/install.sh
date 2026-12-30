#!/bin/sh
# Mynux Linux 安装引导（user / system 范围，prefix 可覆盖，升级/修复，manifest 卸载）。
#
# 源材料是 package-release.py 生成的 Linux 发布 tar.gz（压缩发布文件），
# 不是手工拼装目录。默认 user 范围不需要 root；不硬编码任何发行版路径。
#
# 用法：
#   ./install.sh --release ../Mynux-0.6.0-Linux.tar.gz [--scope user|system]
#                [--prefix DIR] [--update-path] [--no-desktop]
#
# 示例：
#   ./install.sh --release ../Mynux-0.6.0-Linux.tar.gz                 # user 范围到 ~/.local
#   ./install.sh --release ../Mynux-0.6.0-Linux.tar.gz --scope system  # system 到 /usr/local（需 root）
#   ./install.sh --release release.tar.gz --prefix /opt/mynux --update-path

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
# shellcheck source=install_common.sh
. "$SCRIPT_DIR/install_common.sh"

SCOPE="user"
PREFIX=""
RELEASE=""
UPDATE_PATH=0
NO_DESKTOP=0

while [ $# -gt 0 ]; do
  case "$1" in
    --scope) SCOPE="$2"; shift 2 ;;
    --prefix) PREFIX="$2"; shift 2 ;;
    --release) RELEASE="$2"; shift 2 ;;
    --update-path) UPDATE_PATH=1; shift ;;
    --no-desktop) NO_DESKTOP=1; shift ;;
    -h|--help)
      sed -n '2,20p' "$0"; exit 0 ;;
    *) die "未知参数: $1" ;;
  esac
done

[ "$SCOPE" = "user" ] || [ "$SCOPE" = "system" ] || die "--scope 只能是 user 或 system。"
[ -n "$RELEASE" ] || die "必须用 --release 指定 Linux 发布 tar.gz。"
[ -f "$RELEASE" ] || die "发布包不存在: $RELEASE"
require_scope_root "$SCOPE"

if [ -z "$PREFIX" ]; then
  PREFIX=$(default_prefix "$SCOPE")
fi
DATA_DIR=$(data_dir "$PREFIX")
DESK_DIR=$(desktop_dir "$SCOPE")
MANIFEST="$DATA_DIR/manifest.txt"

log "范围: $SCOPE  前缀: $PREFIX"

# 1) 解包压缩发布文件
TMP=$(mktemp -d "${TMPDIR:-/tmp}/mynux-install-XXXXXX")
trap 'rm -rf "$TMP"' EXIT
log "解包: $RELEASE"
tar -xzf "$RELEASE" -C "$TMP"
STAGE=$(locate_stage_root "$TMP")
verify_stage "$STAGE"

# 2) 既有安装判定（升级 / 修复）
UPGRADE=0
if [ -f "$MANIFEST" ]; then
  UPGRADE=1
  log "检测到既有安装清单，按升级/修复处理。"
  # 仅清理旧清单中属于本 prefix 的文件，避免新版不再携带的旧文件残留；
  # 不信任清单中的任意外部路径，也不触碰用户项目。
  while IFS= read -r line; do
    kind=${line%% *}
    path=${line#* }
    [ "$kind" = "file" ] || continue
    case "$path" in
      "$PREFIX/bin/"* | "$DATA_DIR/"*) [ -f "$path" ] && rm -f "$path" ;;
    esac
  done < "$MANIFEST"
fi

# 3) 安装目录
mkdir -p "$PREFIX/bin" "$DATA_DIR"

# 记录本次安装的文件清单（绝对路径），供 uninstall.sh 干净卸载。
MANIFEST_FILES="$TMP/manifest.files"
: > "$MANIFEST_FILES"

install_file() {
  src="$1"; dst="$2"; mode="${3:-755}"
  mkdir -p "$(dirname "$dst")"
  cp -f "$src" "$dst"
  chmod "$mode" "$dst"
  printf 'file %s\n' "$dst" >> "$MANIFEST_FILES"
}

# 4) 二进制入口
install_file "$STAGE/mynux" "$PREFIX/bin/mynux" 755
install_file "$STAGE/mynuxc" "$PREFIX/bin/mynuxc" 755
if [ -d "$STAGE/bin" ]; then
  for src in "$STAGE/bin"/*; do
    [ -f "$src" ] || continue
    install_file "$src" "$PREFIX/bin/$(basename "$src")" 755
  done
fi

# 5) 随附数据：app 模块、examples、tests、docs、benchmarks
copy_tree() {
  src="$1"; dst="$2"
  [ -d "$src" ] || return 0
  mkdir -p "$dst"
  cp -R "$src/." "$dst/"
  # 记录目录内每个文件到 manifest
  (cd "$dst" && find . -type f | sed "s|^\./||" | while read -r rel; do
    printf 'file %s/%s\n' "$dst" "$rel" >> "$MANIFEST_FILES"
  done)
}
copy_tree "$STAGE/app" "$DATA_DIR/app"
copy_tree "$STAGE/examples" "$DATA_DIR/examples"
copy_tree "$STAGE/tests" "$DATA_DIR/tests"
copy_tree "$STAGE/docs" "$DATA_DIR/docs"
copy_tree "$STAGE/benchmarks" "$DATA_DIR/benchmarks"
copy_tree "$STAGE/installer/linux" "$DATA_DIR/installer/linux"
copy_tree "$STAGE/installer/audit" "$DATA_DIR/installer/audit"

# 6) 桌面条目（可选）
if [ "$NO_DESKTOP" -eq 0 ]; then
  mkdir -p "$DESK_DIR"
  DESK_FILE="$DESK_DIR/mynux.desktop"
  cat > "$DESK_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=Mynux
Comment=Mynux language runtime
Exec="$PREFIX/bin/mynux"
Terminal=true
Categories=Development;
EOF
  printf 'desktop %s\n' "$DESK_FILE" >> "$MANIFEST_FILES"
  log "桌面条目: $DESK_FILE"
fi

# 7) PATH 托管块（仅 user 范围；幂等，只追加自己的条目，不清空原值）
if [ "$UPDATE_PATH" -eq 1 ] && [ "$SCOPE" = "user" ]; then
  RC_FILE="${HOME}/.bashrc"
  touch "$RC_FILE"
  # 升级或改变 prefix 时先剥离旧托管块，再写入当前路径；保留其他 shell 配置。
  if grep -qF "$MYNUX_MARK_BEGIN" "$RC_FILE"; then
    awk -v b="$MYNUX_MARK_BEGIN" -v e="$MYNUX_MARK_END" '
      $0 == b {skip=1}
      !skip {print}
      $0 == e {skip=0}
    ' "$RC_FILE" > "$RC_FILE.mynux-tmp"
    mv "$RC_FILE.mynux-tmp" "$RC_FILE"
  fi
  {
    printf '\n%s\n' "$MYNUX_MARK_BEGIN"
    printf 'case ":$PATH:" in *":%s/bin:"*) ;; *) export PATH="%s/bin:$PATH" ;; esac\n' "$PREFIX" "$PREFIX"
    printf '%s\n' "$MYNUX_MARK_END"
  } >> "$RC_FILE"
  log "已更新 $RC_FILE 中的 Mynux PATH 托管块。"
  # 无论托管块是新建还是已存在，都把 rc 文件记入 manifest，供卸载定位并剥离托管块。
  printf 'rc %s\n' "$RC_FILE" >> "$MANIFEST_FILES"
fi

# 8) 写 manifest（卸载依据）
cp -f "$MANIFEST_FILES" "$MANIFEST"
log "安装清单: $MANIFEST"

if [ "$UPGRADE" -eq 1 ]; then
  log "升级/修复完成。"
else
  log "安装完成。"
fi
log "可执行文件: $PREFIX/bin/mynux"
if [ "$UPDATE_PATH" -eq 0 ]; then
  log "提示: 未修改 PATH；可将 $PREFIX/bin 加入 PATH，或使用 --update-path 重装。"
fi
