#!/bin/sh
# Stands in for any of the five CLIs in tests. It answers "<name> reply <n>", keeps
# what it was asked under $RAINBOW_FAKE_ROOT, and obeys marker files there:
#   fail-NAME  exit with status 3      slow-NAME  hang until killed
#   done-NAME  sign off with the stop token
# Asked to vote, to review or to pick roles, it adds the line the council reads:
#   reject-NAME      holds a number: vote against that many times, then approve
#   novote-NAME      answer a vote without casting one
#   failreview-NAME  holds a number: fail that many reviews, then pass
#   roles-NAME       the roles to pick, one per line
set -eu
me=${0##*/}
root=$RAINBOW_FAKE_ROOT

n=0
if [ -f "$root/count-$me" ]; then read -r n < "$root/count-$me"; fi
n=$((n + 1))
printf '%s\n' "$n" > "$root/count-$me"

prompt=''
last=''
session=''
model=''
previous=''
for arg do
    case "$previous" in
        -p) prompt=$arg ;;
        -o) last=$arg ;;
        --resume | --session | --conversation | --session-id | resume) session=$arg ;;
        --model | -m) model=$arg ;;
    esac
    previous=$arg
done
case "$me" in
    codex | opencode) for arg do prompt=$arg; done ;;
esac
printf '%s' "$prompt" > "$root/prompt-$me-$n"
printf '%s\n' "$session" > "$root/session-$me-$n"
printf '%s\n' "$model" > "$root/model-$me-$n"

if [ -e "$root/slow-$me" ]; then
    : > "$root/started-$me"
    exec /bin/sleep 30
fi
if [ -e "$root/fail-$me" ]; then
    printf 'boom from %s\n' "$me" >&2
    exit 3
fi

text="$me reply $n"
json=$text
add() {
    text="$text
$1"
    json="$json\\n$1"
}
# True as often as the number in the marker file says, which it counts down.
spend() {
    [ -f "$root/$1-$me" ] || return 1
    read -r left < "$root/$1-$me"
    [ "$left" -gt 0 ] || return 1
    printf '%s\n' $((left - 1)) > "$root/$1-$me"
}
if [ -e "$root/done-$me" ]; then add '<<RAINBOW_DONE>>'; fi
case "$prompt" in
    *"Vote on the chair's proposal above"*)
        if [ -e "$root/novote-$me" ]; then add 'I have not made up my mind.'
        elif spend reject; then add 'VOTE: REJECT'
        else add 'VOTE: APPROVE'; fi ;;
    *'Check the work reported above'*)
        if spend failreview; then add 'VERDICT: FAIL'; else add 'VERDICT: PASS'; fi ;;
    *'role names only'*)
        if [ -f "$root/roles-$me" ]; then
            while read -r picked; do add "$picked"; done < "$root/roles-$me"
        fi ;;
esac

case "$me" in
    claude)
        printf '{"type":"result","is_error":false,"result":"%s","session_id":"ses_claude","usage":{"input_tokens":7,"output_tokens":5},"modelUsage":{"claude-opus-5-5":{"outputTokens":5}}}\n' "$json"
        ;;
    codex)
        (umask 077; printf '%s\n' "$text" > "$last")
        printf '%s\n' '{"type":"thread.started","thread_id":"thr_codex"}' \
            '{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":6}}'
        ;;
    agy)
        printf '{"conversation_id":"conv_agy","status":"SUCCESS","response":"%s"}\n' "$json"
        ;;
    grok)
        printf '%s\n' "$text"
        ;;
    opencode)
        printf '{"type":"text","sessionID":"ses_oc","part":{"type":"text","text":"%s"}}\n' "$json"
        ;;
    *) exit 99 ;;
esac
