#!/bin/sh
# Mynux 0.6 setup launcher.
#
# Runs installer/setup.py with the system Python 3.  Works whether this script
# sits in the release root (next to installer/) or inside installer/ itself.
here=$(cd "$(dirname "$0")" && pwd)
if [ -f "$here/installer/setup.py" ]; then
  script="$here/installer/setup.py"
elif [ -f "$here/setup.py" ]; then
  script="$here/setup.py"
else
  echo "找不到 installer/setup.py；请把本脚本放在 Mynux 发布目录内运行。" >&2
  exit 1
fi
for py in python3 python; do
  if command -v "$py" >/dev/null 2>&1; then
    exec "$py" "$script" "$@"
  fi
done
echo "需要 Python 3 才能运行安装引导程序；请先安装 python3。" >&2
exit 1
