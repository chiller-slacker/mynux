#!/bin/bash
ulimit -n 1024
echo "ulimit: $(ulimit -n)"
cd /home/kali/Mynux-Linux
for f in b_rec_01 b_rec_02 b_rec_03; do
  echo "== $f =="
  ./mynux run independent-tests/redteam-030/$f.mynux 2>&1
  echo "exit=$?"
done
echo "== EMFILE/Too-many-open-files scan =="
