#!/bin/sh
# Check this machine for what tuicr needs: to run, and to build from source.
#
#   scripts/check-deps.sh            everything
#   scripts/check-deps.sh --run      only what running tuicr uses
#   scripts/check-deps.sh --build    only what building it from source uses
#
# Nothing is installed or changed. For each missing program the script
# prints the command that installs it with this machine's package manager.
# Exit status: 0 when nothing required is missing, 1 otherwise.

set -u

want_run=1
want_build=1
case "${1:-}" in
    --run) want_build=0 ;;
    --build) want_run=0 ;;
    "") ;;
    -h | --help)
        sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
        exit 0
        ;;
    *)
        echo "unknown option: $1 (try --help)" >&2
        exit 2
        ;;
esac

if [ -t 1 ]; then
    green=$(printf '\033[32m') red=$(printf '\033[31m')
    yellow=$(printf '\033[33m') dim=$(printf '\033[2m') off=$(printf '\033[0m')
else
    green='' red='' yellow='' dim='' off=''
fi

missing_required=0
install_list=''

have() { command -v "$1" >/dev/null 2>&1; }

# The package manager, and what it calls a package that this script names
# by its command.
manager=''
for candidate in brew apt-get dnf pacman zypper apk; do
    if have "$candidate"; then
        manager=$candidate
        break
    fi
done

package_for() {
    case "$manager:$1" in
        *:rg) echo ripgrep ;;
        apt-get:cc) echo build-essential ;;
        apk:cc) echo build-base ;;
        dnf:cc | zypper:cc | pacman:cc) echo gcc ;;
        # Xcode's command line tools (xcode-select --install) and rustup's
        # own installer: not packages.
        brew:cc | *:cargo) echo '' ;;
        apt-get:clangd | dnf:clangd | zypper:clangd) echo clangd ;;
        pacman:clangd | apk:clangd) echo clang ;;
        brew:clangd) echo llvm ;;
        apt-get:pkg-config | dnf:pkg-config | zypper:pkg-config) echo pkg-config ;;
        pacman:pkg-config) echo pkgconf ;;
        apk:pkg-config) echo pkgconf ;;
        brew:gh | apt-get:gh | dnf:gh | zypper:gh) echo gh ;;
        pacman:gh | apk:gh) echo github-cli ;;
        *:glab) echo glab ;;
        *:hg) echo mercurial ;;
        *:jj) echo jujutsu ;;
        *) echo "$1" ;;
    esac
}

install_command() {
    case "$manager" in
        brew) echo "brew install $1" ;;
        apt-get) echo "sudo apt-get install -y $1" ;;
        dnf) echo "sudo dnf install -y $1" ;;
        pacman) echo "sudo pacman -S --needed $1" ;;
        zypper) echo "sudo zypper install -y $1" ;;
        apk) echo "sudo apk add $1" ;;
        *) echo "install $1 with your package manager" ;;
    esac
}

# report <required|recommended|optional> <command> <what it is for> [version command]
report() {
    level=$1 name=$2 purpose=$3 version_command=${4:-}
    if have "$name"; then
        version=''
        if [ -n "$version_command" ]; then
            version=$(sh -c "$version_command" 2>/dev/null | head -n 1)
        fi
        printf '  %sok%s       %-10s %s%s%s\n' "$green" "$off" "$name" "$dim" "${version:-$(command -v "$name")}" "$off"
        return 0
    fi
    case "$level" in
        required)
            printf '  %sMISSING%s  %-10s %s\n' "$red" "$off" "$name" "$purpose"
            missing_required=1
            ;;
        recommended) printf '  %smissing%s  %-10s %s\n' "$yellow" "$off" "$name" "$purpose" ;;
        *) printf '  %s-%s        %-10s %s%s%s\n' "$dim" "$off" "$name" "$dim" "$purpose" "$off" ;;
    esac
    if [ "$level" != optional ]; then
        package=$(package_for "$name")
        if [ -n "$package" ]; then
            install_list="$install_list $package"
        fi
    fi
    return 1
}

# True when version $1 is at least $2 (dotted numbers).
at_least() {
    [ "$(printf '%s\n%s\n' "$2" "$1" | sort -t. -k1,1n -k2,2n -k3,3n | head -n 1)" = "$2" ]
}

echo "tuicr dependency check ($(uname -s) $(uname -m)${manager:+, $manager})"

if [ "$want_run" = 1 ]; then
    echo
    echo "To run"
    report required git "every git repository is read and changed through it" "git --version"
    report recommended rg "the first find in files of a repository (git grep is used without it; later searches use tuicr's own index either way)" "rg --version"

    echo
    echo "Optional, by feature"
    report optional clangd "C/C++ code intelligence: definition, usages, symbol info" "clangd --version"
    report optional cmake "':lsp cmake', a compile database for clangd" "cmake --version"
    report optional gh "GitHub pull request review" "gh --version"
    report optional glab "GitLab merge request review" "glab --version"
    report optional tea "Gitea pull request review" "tea --version"
    report optional bkt "Bitbucket Cloud pull request review" "bkt --version"
    report optional az "Azure DevOps pull request review (or a PAT)" "az version --query '\"azure-cli\"' -o tsv"
    report optional jj "Jujutsu repositories" "jj --version"
    report optional hg "Mercurial repositories" "hg --version -q"

    echo
    echo "Environment"
    if have tuicr; then
        printf '  %sok%s       %-10s %s%s (%s)%s\n' "$green" "$off" tuicr "$dim" "$(tuicr --version 2>/dev/null | head -n 1)" "$(command -v tuicr)" "$off"
    else
        printf '  %s-%s        %-10s %snot on PATH yet%s\n' "$dim" "$off" tuicr "$dim" "$off"
    fi
    editor=${EDITOR:-}
    if [ -z "$editor" ]; then
        printf '  %s-%s        %-10s %snot set: where the built-in editor is not used, e opens vi%s\n' "$dim" "$off" EDITOR "$dim" "$off"
    elif have "${editor%% *}"; then
        printf '  %sok%s       %-10s %s%s%s\n' "$green" "$off" EDITOR "$dim" "$editor" "$off"
    else
        printf '  %smissing%s  %-10s %s is set but not on PATH\n' "$yellow" "$off" EDITOR "$editor"
    fi
    # Copying a review needs somewhere to put it. tuicr goes through tmux
    # or the terminal (OSC 52) inside tmux, zellij or an SSH session, and
    # to the desktop's clipboard otherwise.
    if [ -n "${TMUX:-}" ]; then
        clipboard="through tmux"
    elif [ -n "${ZELLIJ:-}" ] || [ -n "${SSH_TTY:-}" ]; then
        clipboard="through the terminal (OSC 52: kitty, WezTerm, iTerm2 and most others accept it)"
    elif [ "$(uname -s)" = Darwin ]; then
        clipboard="pbcopy"
    elif [ -n "${WAYLAND_DISPLAY:-}" ]; then
        clipboard="Wayland"
    elif [ -n "${DISPLAY:-}" ]; then
        clipboard="X11"
    else
        clipboard=''
    fi
    if [ -n "$clipboard" ]; then
        printf '  %sok%s       %-10s %s%s%s\n' "$green" "$off" clipboard "$dim" "$clipboard" "$off"
    else
        printf '  %smissing%s  %-10s no desktop, tmux, zellij or SSH terminal to copy a review through (tuicr --stdout prints it)\n' "$yellow" "$off" clipboard
    fi
fi

if [ "$want_build" = 1 ]; then
    echo
    echo "To build from source"
    if [ "$want_run" = 0 ]; then
        report required git "cargo fetches the built-in editor's sources with it" "git --version" || true
    fi
    if report required cargo "the Rust toolchain: https://rustup.rs" "cargo --version"; then
        rustc_version=$(rustc --version 2>/dev/null | awk '{print $2}' | sed 's/-.*//')
        if [ -n "$rustc_version" ] && ! at_least "$rustc_version" 1.90.0; then
            printf '  %sMISSING%s  %-10s rustc %s is older than 1.90, which the built-in editor needs: rustup update (or build with --no-default-features)\n' "$red" "$off" rustc "$rustc_version"
            missing_required=1
        fi
    else
        printf '           %sinstall it with: curl --proto =https --tlsv1.2 -sSf https://sh.rustup.rs | sh%s\n' "$dim" "$off"
    fi
    report required cc "a C compiler: libgit2 and the syntax grammars are compiled from source" "cc --version" || true
    report optional pkg-config "lets the build use the system's zlib instead of compiling one" "pkg-config --version" || true
    if [ "$want_run" = 0 ]; then
        report optional cmake "only a static (musl) build needs it, for zlib-ng" "cmake --version" || true
    fi
fi

echo
install_list=$(echo "$install_list" | tr ' ' '\n' | sort -u | tr '\n' ' ' | sed 's/^ *//; s/ *$//')
if [ -n "$install_list" ]; then
    echo "Install what is missing:"
    echo "  $(install_command "$install_list")"
fi
if [ "$missing_required" = 1 ]; then
    echo "${red}Something required is missing.${off}"
    exit 1
fi
echo "${green}Nothing required is missing.${off}"
