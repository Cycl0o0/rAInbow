#!/bin/sh
set -eu

quote_json() {
    rest=$1
    printf '"'
    while [ -n "$rest" ]; do
        suffix=${rest#?}
        char=${rest%"$suffix"}
        case "$char" in
            '"') printf '%s' '\"' ;;
            '\') printf '%s' '\\' ;;
            '
') printf '%s' '\n' ;;
            "$(printf '\t')") printf '%s' '\t' ;;
            *) printf '%s' "$char" ;;
        esac
        rest=$suffix
    done
    printf '"'
}

{
    printf '['
    separator=
    for arg do
        printf '%s' "$separator"
        quote_json "$arg"
        separator=,
    done
    printf ']\n'
} > "$RAINBOW_FAKE_ARGV"

[ "$(pwd -P)" = "$RAINBOW_FAKE_CWD" ]
if IFS= read -r unexpected; then exit 98; fi

case "$RAINBOW_FAKE_CASE" in
    exit2) printf '\033[31mboom\033[0m\n' >&2; exit 2 ;;
    empty-opencode) printf '%s\n' '{"type":"text","part":{"text":""}}'; exit ;;
    wait|orphan)
        /bin/sleep 20 &
        pid=$!
        printf '%s\n' grok-partial
        printf '%s\n' "$pid" > "$RAINBOW_FAKE_CHILD"
        if [ "$RAINBOW_FAKE_CASE" = wait ]; then
            wait "$pid"
        fi
        exit
        ;;
esac

case "${0##*/}" in
    claude)
        printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"claude-ok","session_id":"ses_claude","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4}}'
        ;;
    codex)
        # Stop scanning at -o so a literal prompt (even on resume) stays data.
        while [ "$#" -gt 0 ] && [ "$1" != -o ]; do shift; done
        [ "$#" -ge 2 ]
        [ ! -e "$2" ]
        (umask 077; printf 'codex-ok\n' > "$2")
        printf '%s\n' \
            '{"type":"thread.started","thread_id":"thr_codex"}' \
            '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"codex-ok"}}' \
            '{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":6}}'
        if [ "$RAINBOW_FAKE_CASE" = codex-last-wins ]; then
            (umask 077; printf 'file wins\n' > "$2")
        elif [ "$RAINBOW_FAKE_CASE" = codex-exit2 ]; then
            exit 2
        fi
        ;;
    agy)
        printf '%s\n' '{"conversation_id":"conv_agy","status":"SUCCESS","response":"agy-ok\n","usage":{"input_tokens":1,"output_tokens":2}}'
        ;;
    grok)
        printf 'grok-ok\n'
        ;;
    opencode)
        printf '%s\n' \
            '{"type":"step_start","sessionID":"ses_oc","part":{"type":"step-start"}}' \
            '{"type":"text","sessionID":"ses_oc","part":{"type":"text","text":"opencode-ok"}}'
        ;;
    *) exit 99 ;;
esac
