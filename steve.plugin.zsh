# steve: press ? at an empty zsh prompt to ask an agent.
#
# Anywhere else ? types itself (globs like `ls file?.txt`, URLs). In the box: Enter
# sends, ↑ continues this shell's last conversation, Esc goes back to the prompt.
# A suggested command goes onto your prompt with Tab, or runs with Enter.
#
# Works with antidote, zinit, oh-my-zsh custom plugins or a plain `source`. Load it
# after zsh-vi-mode if you use that (it rebinds viins).
#
# Settings: STEVE_BIN (the binary), STEVE_AGENT, STEVE_MODEL, STEVE_EFFORT,
# STEVE_TIMEOUT, STEVE_STATE_DIR; ~/.config/steve/config.toml.

[[ -o interactive ]] || return 0
zmodload zsh/datetime 2>/dev/null
zmodload -F zsh/files b:zf_rm b:zf_mkdir 2>/dev/null

typeset -g _steve_dir=${${(%):-%x}:A:h}
# The binary: $STEVE_BIN, one next to this file (a release download or a build), or steve on PATH.
if [[ -z ${STEVE_BIN-} ]]; then
  if [[ -x $_steve_dir/steve ]]; then typeset -g STEVE_BIN=$_steve_dir/steve
  else typeset -g STEVE_BIN=steve; fi
fi
typeset -ga _steve_recent=()
typeset -g _steve_cmd= _steve_ran=0
typeset -g _steve_state=${STEVE_STATE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/steve}/shell-$$-${EPOCHSECONDS:-0}-$RANDOM

# The old ask.zsh helpers go away when steve is loaded.
unalias '?' '??' '???' 2>/dev/null

# Remember each command for context; commands that start with a space or look like
# they hold a secret are only noted as private.
_steve_preexec() {
  emulate -L zsh; setopt extended_glob
  _steve_ran=1 _steve_cmd=$1
  [[ $1 == [[:space:]]* || $1 == (#i)*(token|secret|passw|api[_-]#key|bearer|authorization)* ]] && _steve_cmd=$'\0private'
}

# Runs first among precmd hooks, so it sees the real $? and Atuin's history ID
# before Atuin's own hook clears it.
_steve_precmd() {
  local st=$?
  if (( _steve_ran )); then
    _steve_ran=0
    if [[ $_steve_cmd == $'\0private' ]]; then _steve_recent+=(- - '(private command, not shown)')
    else _steve_recent+=("${ATUIN_HISTORY_ID:--}" "$st" "$_steve_cmd"); fi
    (( $#_steve_recent > 24 )) && shift 3 _steve_recent
  fi
  return $st
}

_steve_zshexit() { [[ -n $_steve_state ]] && command rm -rf -- $_steve_state }

_steve_widget() {
  emulate -L zsh
  # Only at an empty prompt; with typeahead (a paste) ? is just a character.
  if [[ -n $BUFFER || -n $PREBUFFER || $CONTEXT != start || ${PENDING:-0} -gt 0 || -z $TTY ]]; then
    zle self-insert; return
  fi
  if [[ ! -x ${commands[$STEVE_BIN]:-$STEVE_BIN} ]]; then
    zle self-insert; zle -M "steve: $STEVE_BIN not found (set STEVE_BIN)"; return
  fi
  [[ -d $_steve_state ]] || zf_mkdir -p -m 700 -- $_steve_state 2>/dev/null || command mkdir -p -m 700 -- $_steve_state || return 1
  local res=$_steve_state/result ctx=$_steve_state/context
  zf_rm -f -- $res 2>/dev/null
  print -rn -- "${(pj:\0:)_steve_recent}" >| $ctx
  # If steve dies in raw mode, zsh would keep those settings: restore them.
  local tty_saved=$(command stty -g <$TTY 2>/dev/null)
  # $TTY, not /dev/tty: on macOS crossterm cannot poll a /dev/tty descriptor.
  ${commands[$STEVE_BIN]:-$STEVE_BIN} --zle --result $res --context $ctx --state $_steve_state <$TTY >$TTY 2>&1
  [[ -n $tty_saved ]] && command stty $tty_saved <$TTY 2>/dev/null
  # steve hides the cursor while it runs; show it even if steve was killed.
  print -n -- $'\e[?25h' >$TTY
  local placement= action= cmd=
  [[ -r $res ]] && { IFS= read -r placement; IFS= read -r action; IFS= read -r -d '' cmd } <$res
  zf_rm -f -- $res $ctx 2>/dev/null
  if [[ $placement == inplace ]]; then
    # Nothing was printed: redraw the prompt where it was.
    [[ $action == (edit|run) ]] && BUFFER=$cmd CURSOR=$#cmd
    zle reset-prompt
  else
    # steve left its transcript above; a fresh prompt goes under it.
    zle -I
    [[ $action == (edit|run) ]] && BUFFER=$cmd CURSOR=$#cmd
  fi
  print -n -- ${zle_bracketed_paste[1]} >$TTY
  [[ $action == run && -n $cmd ]] && zle accept-line
  return 0
}

zle -N steve-or-self-insert _steve_widget
bindkey -M emacs '?' steve-or-self-insert
bindkey -M viins '?' steve-or-self-insert
bindkey -M isearch '?' self-insert 2>/dev/null

autoload -Uz add-zsh-hook
add-zsh-hook preexec _steve_preexec
add-zsh-hook zshexit _steve_zshexit
precmd_functions=(_steve_precmd ${precmd_functions:#_steve_precmd})
