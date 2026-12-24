#!/bin/bash
# Programs of everyday (tools/programs.lock) at work on small jobs: each
# prints "ok: NAME", or "FAILED: NAME" with its status. Then "all-done". The
# "programs-linux" session of tools/test-boot.sh runs this in arcane; it works
# the same on Linux.
export PATH=/usr/bin:/bin HOME=/tmp/home LANG=C.UTF-8 TZ=UTC0
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$HOME" /tmp/work && cd /tmp/work || exit 1

# t NAME: runs the bash lines of its input
t() {
  echo "== $1"
  local lines s
  lines=$(cat)
  (set -e -o pipefail; eval "$lines") </dev/null
  s=$?
  if [ $s = 0 ]; then echo "ok: $1"; else echo "FAILED: $1 ($s)"; fi
}

t coreutils <<'T'
echo hi > a; cp -p a b; mv b c; cat c; ls -la; [ "$(wc -l < c)" = 1 ]
[ "$(sort -r <(seq 5) | head -1)" = 5 ]; md5sum a | grep 764efa883dda1e11db47671c4a3bbd9e
df . ; date; id; uname -a; nproc
touch -d "2020-01-02 03:04:05 UTC" old; [ "$(stat -c %Y old)" = 1577934245 ]
cp -p old kept; [ kept -ot a ]; [ "$(stat -c %Y kept)" = 1577934245 ]
chmod 640 a; [ "$(stat -c %a a)" = 640 ]; (umask 077; touch um; [ "$(stat -c %a um)" = 600 ])
ln -s a sl; [ "$(readlink sl)" = a ]; cat sl; mkfifo p; (echo through > p) & [ "$(cat p)" = through ]
timeout 0.2 sleep 9 || [ $? = 124 ]; seq 100000 | tee s1 | cmp - <(seq 100000); split -l 30000 s1 s1.; cat s1.a? | cmp - s1
T
t find <<'T'
mkdir -p d/e/f; echo x > d/e/f/x.c; echo y > d/y.c
[ "$(find d -name '*.c' -exec basename {} \; | sort | tr '\n' ' ')" = "x.c y.c " ]
[ "$(find d -type d | wc -l)" = 3 ]; find d -name '*.c' -print0 | xargs -0 ls -l
T
t text <<'T'
[ "$(seq 1 100 | grep 7 | sed s/7/x/ | awk '{n++} END {print n}')" = 19 ]
echo a b c | gawk '{print $2}'; echo hi > ed; sed -i s/hi/ho/ ed; [ "$(cat ed)" = ho ]
seq 5 > l1; seq 2 6 > l2; diff l1 l2 || true
T
t dd <<'T'
dd if=/dev/zero of=z bs=64k count=20; truncate -s 100k z; [ "$(stat -c %s z)" = 102400 ]
truncate -s 3M z; cmp z <(head -c 3M /dev/zero); dd if=/dev/urandom of=rnd bs=1M count=3
dd if=rnd of=z bs=1k skip=10 seek=20 count=5 conv=notrunc; cmp <(tail -c +20481 z | head -c 5120) <(tail -c +10241 rnd | head -c 5120)
T
t tar <<'T'
for c in -c -cz -cJ "-c --zstd"; do rm -rf x; mkdir x; tar $c -f d.tar d; tar xf d.tar -C x; diff -r d x/d; done
tar tvf d.tar
T
t compress <<'T'
seq 20000 > s
for c in gzip xz zstd; do $c -k -f s; done
gzip -dc s.gz | cmp - s; xz -dc s.xz | cmp - s; zstd -dc s.zst | cmp - s
xz -T2 -kf s; xz -t s.xz; zstd -T2 -f s -o s2.zst; zstd -dc s2.zst | cmp - s
T
t rsync <<'T'
rm -rf r; rsync -a d/ r/; diff -r d r; echo more >> d/y.c; rsync -av d/ r/ | grep y.c; [ "$(rsync -av d/ r/ | grep -c y.c)" = 0 ]
rm d/y.c; rsync -a --delete d/ r/; diff -r d r
T
t perl <<'T'
perl -e 'use POSIX; use Fcntl qw(:flock); my $p = fork(); if (!$p) { exit 3 } waitpid($p, 0); $? >> 8 == 3 or die;
  open(F, "ls|"); my @l = <F>; @l > 3 or die; open(G, ">lk"); flock(G, LOCK_EX) or die; print "perl ", scalar(@l), "\n"'
T
t lua <<'T'
lua5.4 -e 'assert(os.time() > 0) local p = io.popen("echo sub") assert(p:read("a") == "sub\n") p:close() assert(os.rename("ed", "ed2")) print("lua")'
T
t sqlite <<'T'
rm -f q.db*; [ "$(sqlite3 q.db 'create table t(a,b); insert into t values(1,2),(3,4); select sum(a*b) from t; pragma journal_mode=wal;
  insert into t values(5,6); select count(*) from t; vacuum; pragma integrity_check;' | tr '\n' ' ')" = "14 wal 3 ok " ]
T
t openssl <<'T'
[ "$(echo abc | openssl sha256 | cut -d' ' -f2)" = edeaaff3f1774ad2888673770c6d64097e391bc362d7d6fb34982ddf0efd18cb ]
openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out c.pem -days 3 -subj /CN=localhost 2>/dev/null
openssl x509 -in c.pem -noout -subject; openssl enc -aes-256-cbc -pbkdf2 -k pw -in s | openssl enc -d -aes-256-cbc -pbkdf2 -k pw | cmp - s
T
t make <<'T'
rm -rf mk; mkdir mk; cd mk; echo 1 > in
printf 'out: in\n\tcp in out; echo built\nall: a b c\na b c:\n\t@sleep 0.2; echo $@\n' > Makefile
make | grep built; make | grep 'up to date'; sleep 1; echo 2 > in; make | grep built; [ "$(make -j3 all | sort | tr '\n' ' ')" = "a b c " ]
T
t gcc <<'T'
printf '#include <stdio.h>\n#include <pthread.h>\nvoid *f(void *a) { return a; }\nint main(void) { pthread_t t; void *r; pthread_create(&t, 0, f, "x"); pthread_join(t, &r); return printf("compiled %%s\\n", (char *)r) != 11; }\n' > g.c
gcc -O2 -Wall -o g g.c; ./g; gcc -static -no-pie -o gs g.c; ./gs; gcc -g -c g.c; ar rcs libg.a g.o; nm libg.a | grep pthread_create
T
t git <<'T'
export GIT_PAGER=cat; rm -rf g1 g2; git config --global user.name a; git config --global user.email a@b; git config --global init.defaultBranch main
git init g1; cd g1; seq 100 > f; mkdir s; echo q > s/q; git add .; git commit -qm one; echo more >> f; [ "$(git status --short)" = " M f" ]
git commit -qam two; [ "$(git log --oneline | wc -l)" = 2 ]; cd ..; git clone -q g1 g2; cd g2; [ "$(git log --oneline | wc -l)" = 2 ]
git gc -q; git fsck; echo z > z; git add z; git commit -qm three; git push -q origin HEAD:other; git diff HEAD~1 | grep '^+z$'
git -C ../g1 merge -q other; diff ../g1/z z; git stash list; git worktree add -q ../g3 HEAD~1 2>&1; [ ! -e ../g3/z ]; git worktree remove ../g3
T
t python <<< "python3 $here/all.py"
t node <<< "node $here/all.js"
echo "all-done"
