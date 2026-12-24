# What jyu draws for programs, as a picture (tools/test-boot.sh looks at its
# pixels) and as answers. Run by bash: term.sh colours | ask | resized | deaf
e=$'\e'
case $1 in
colours)
    printf '%s' "$e[2J$e[H$e]2;a title ü$e\\"
    # Row 2: blocks of true colour, of the 256, and of the 16.
    printf '%s' "$e[2;1H$e[48;2;18;52;86m        $e[48:2::171:205:239m        $e[48;5;208m        $e[42m        $e[0m"
    # Row 4: a frame, half blocks and shades; row 7: other alphabets, and
    # signs two cells wide, with a mark after each.
    printf '%s' "$e[3;1H┌──────┐$e[4;1H│$e[31m██▀▄$e[m░▒│$e[5;1H└──────┘"
    printf '%s' "$e[7;1HΑλφα Ωμέγα Привет Ёж → ← ✓ é ñ"
    printf '%s' "$e[8;1H日本|$e[8;11H$e[7m inverse $e[27m $e[1mbold$e[22m $e[2mdim$e[22m $e[3mitalic$e[23m $e[4munder$e[24m $e[9mstruck$e[m"
    printf '%s' "$e[10;1H$e(0lqqk$e(B$e[5 q"
    read -rsn1
    ;;
ask)
    # Each question, and the answer as text.
    ask() {
        printf '%s' "$2"
        a=
        while IFS= read -rsn1 -t 2 c; do
            a+=$c
            [[ $c == "$3" ]] && break
        done
        printf '%s %q\n' "$1" "$a"
    }
    old=$(stty -g)
    stty raw -echo opost
    ask device "$e[c" c
    ask second "$e[>c" c
    ask place "$e[3;7H$e[6n" R
    ask size "$e[18t" t
    ask paste "$e[?2004\$p" y
    ask sync "$e[?2026\$p" y
    # The clipboard is not given away, nor taken.
    ask clipboard "$e]52;c;?$e\\" "\\"
    stty "$old"
    ;;
resized)
    # The window's new size, once it has one; a job behind does not hear it.
    set -m
    (trap 'echo behind heard it' WINCH; while :; do sleep 0.2; done) &
    trap 'sleep 0.5; stty size; kill %1; exit' WINCH
    echo waiting
    while :; do read -rsn1 -t 1; done
    ;;
deaf)
    # Nothing a key sends ends it, and it waits for keys.
    trap '' INT QUIT TSTP
    echo deaf
    while :; do read -rsn1; done
    ;;
esac
