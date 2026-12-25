#!/bin/bash
# Tools that look into other programs, draw on terminals or serve
# (tools/tools.lock), at work: each part prints "ok: NAME", or "FAILED: NAME"
# with its status. Then "all-done". Run in arcane by the "linux-tools" part of
# tools/test-boot.sh; run.sh NAME... runs only those.
export PATH=/usr/bin:/bin:/usr/sbin:/usr/libexec/postgresql17 HOME=/tmp/home LANG=C.UTF-8 TERM=screen
mkdir -p "$HOME" /tmp/tools /var/tmp && cd /tmp/tools || exit 1
only=" $* "

# t NAME: runs the bash lines of its input
t() {
  local lines s
  lines=$(cat)
  [ "$only" = "  " ] || [[ $only == *" $1 "* ]] || return
  echo "== $1"
  (set -e -o pipefail; eval "$lines") </dev/null
  s=$?
  if [ $s = 0 ]; then echo "ok: $1"; else echo "FAILED: $1 ($s)"; fi
}

t strace <<'T'
strace -f -o out bash -c '/bin/cat /etc/hostname /none; exit 3' && false || [ $? = 3 ]
grep -q 'execve("/bin/cat"' out; grep -q '"/none".*ENOENT' out; grep -q '+++ exited with 3 +++' out
strace -c -o sum ls / >/dev/null; grep -q getdents64 sum
sleep 3 & sleep 0.5; timeout 2 strace -p $! -o att || true; grep -q nanosleep att; wait
T
t gdb <<'T'
cat > p.c <<'C'
#include <stdio.h>
#include <stdlib.h>
int add(int a, int b) { int c = a + b; return c; }
int main(int n, char **v) {
  int s = 0;
  for (int i = 0; i < 3; i++)
    s = add(s, i);
  s++;
  printf("sum %d\n", s);
  if (n > 1) *(volatile int *)0 = 1;
  return 0;
}
C
gcc -g -O0 -o p p.c
gdb -batch -ex 'break add if b == 2' -ex run -ex bt -ex 'print a' -ex finish -ex next -ex 'set var s = 40' -ex 'set can-use-hw-watchpoints 0' -ex 'watch s' -ex continue -ex 'info registers rip' -ex kill p > g 2>&1 || { cat g; false; }
cat g; grep -q '#1 .* in main' g; grep -q '^\$1 = 1' g; grep -q 'Value returned is \$2 = 3' g; grep -q '^New value = 41' g
gdb -batch -ex run -ex bt --args p x > g2 2>&1; grep -q SIGSEGV g2; grep -q ' in main ' g2
T
t vim <<'T'
printf 'one\ntwo\n' > f; vim -N -u NONE -es -c '%s/two/three/' -c 'wq' f; [ "$(tail -1 f)" = three ]
T
t tmux <<'T'
tmux -L t new-session -d -x 80 -y 24 'exec bash --norc'
sleep 2; tmux -L t send-keys 'echo in $((40+2)) tmux' Enter; sleep 2
tmux -L t capture-pane -p | tee pane; grep -q '^in 42 tmux' pane
tmux -L t split-window 'vim -u NONE f2'; sleep 2; tmux -L t send-keys 'ihello from vim' Escape ':wq' Enter; sleep 3
[ "$(cat f2)" = "hello from vim" ]; tmux -L t list-panes; tmux -L t kill-server
T
t http <<'T'
mkdir -p www; seq 100000 > www/n.txt
printf 'server.document-root = "/tmp/tools/www"\nserver.port = 8099\nserver.bind = "127.0.0.1"\n' > l.conf
lighttpd -f l.conf -D & p=$!; sleep 2
curl -s http://127.0.0.1:8099/n.txt | cmp - www/n.txt; curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8099/no | grep 404
kill $p; wait $p || true
T
t ssh <<'T'
mkdir -p "$HOME/.ssh"; rm -f hk "$HOME/.ssh/id"; ssh-keygen -q -t ed25519 -N '' -f hk; ssh-keygen -q -t ed25519 -N '' -f "$HOME/.ssh/id"
cp "$HOME/.ssh/id.pub" "$HOME/.ssh/ak"
printf 'Port 8022\nListenAddress 127.0.0.1\nHostKey /tmp/tools/hk\nAuthorizedKeysFile /tmp/home/.ssh/ak\nStrictModes no\nPidFile none\n' > sshd.conf
/usr/sbin/sshd -D -e -f sshd.conf 2> sshd.log & p=$!; sleep 2
ssh -p 8022 -i "$HOME/.ssh/id" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null 127.0.0.1 'echo over ssh; exit 4' > so || [ $? = 4 ] || { cat sshd.log; false; }
grep -q 'over ssh' so; kill $p; wait $p || true
T
t git <<'T'
git init -q r; cd r; git config user.name a; git config user.email a@b
for i in $(seq 50); do mkdir -p d$((i % 5)); seq $i 200 > d$((i % 5))/f$i; done
git add . && git commit -qm one; git checkout -qb two; x=$(<d1/f1); echo "${x/100/hundred}" > d1/f1; rm d2/f2; git commit -qam two; git checkout -q -
[ "$(git diff --stat HEAD two | tail -1)" = " 2 files changed, 1 insertion(+), 200 deletions(-)" ]
git merge -q two; [ ! -e d2/f2 ]; git gc -q; git fsck; git clone -q . ../r2; [ "$(git -C ../r2 log --oneline | wc -l)" = 2 ]; git status --short
T
t node <<'T'
cat > n.js <<'J'
const http = require('http'), fs = require('fs'), { spawnSync } = require('child_process'), { Worker } = require('worker_threads');
const w = new Worker('require("worker_threads").parentPort.postMessage(6 * 7)', { eval: true });
w.on('message', m => {
  const s = http.createServer((q, r) => fs.readFile('n.js', (e, d) => r.end(d))).listen(0, '127.0.0.1', () =>
    http.get({ port: s.address().port, host: '127.0.0.1' }, r => { let n = 0; r.on('data', d => n += d.length).on('end', () => {
      console.log('node', m, n === fs.statSync('n.js').size, spawnSync('echo', ['child']).stdout.toString().trim()); s.close(); }); }));
});
J
node n.js | tee out; grep -q '^node 42 true child' out
T
t postgres <<'T'
rm -rf pg; initdb -D pg --no-sync --no-locale -A trust > init.log 2>&1 || { tail init.log; false; }
postgres -D pg -k /tmp/tools -c listen_addresses= -c shared_memory_type=sysv > pg.log 2>&1 & p=$!
sleep 8; grep 'ready to accept' pg.log || { cat pg.log; false; }
kill -INT $p; wait $p || true; grep 'database system is shut down' pg.log
T
# No namespaces: it says so, and starts nothing.
t bubblewrap <<'T'
bwrap --ro-bind / / true 2> bw && false; cat bw; grep -qi 'permi\|namespace' bw
T
# Python's own tests, each file alone, and only what fails of them.
# Not those for what jfs has not: paths longer than its limit, names that are
# not UTF-8, hard links to links; nor the one that wants a timer's time left
# finer than jinxed counts it (10 ms).
skip='-i test_walk_above_recursion_limit -i test_walk_many_open_files -i *Pep383Tests* -i test_link_follow_symlinks -i test_timerfd_TFD_TIMER_ABSTIME'
set -f # (the names in `skip` are not files)
for m in signal os posix subprocess select epoll mmap fcntl eintr threadsignals resource pty; do
  t "python-$m" <<T
python3 -m test -W --timeout 1500 $skip test_$m > py 2>&1 || { grep -aE '^(ERROR|FAIL):|^[A-Za-z.]*(Error|Exception)\\b|Timeout|^Result' py; false; }
T
done
echo all-done
