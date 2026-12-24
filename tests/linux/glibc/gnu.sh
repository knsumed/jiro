# Run by Ubuntu's bash on arcane (tools/test-boot.sh puts it, ls and grep
# from the host on the test disk): builtins, a function, a pipe and a
# command substitution through fork and exec, a trap on a signal.
echo "bash: $BASH_VERSION"
for i in 1 2 3; do printf '%d ' "$i"; done; echo
n=$(echo hello arcane | ./grep -c arcane)
echo "grep counted $n"
./ls /arcane/linux/lib64
f() { return 3; }
f; echo "status $?"
trap 'echo "trapped USR1"' USR1
kill -USR1 $$
sleep_pid=0
( exit 4 ) ; echo "subshell $?"
echo "bash: ok"
