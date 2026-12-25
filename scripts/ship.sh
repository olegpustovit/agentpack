#!/bin/sh
# Tag a gated HEAD and push it with the release branches; stops at the first failure.
#   scripts/ship.sh next [patch|minor]       print the tag ship would use (the next free number)
#   scripts/ship.sh push [patch|minor|TAG]   tag HEAD and push it atomically
# RELEASE_BRANCHES (default: dev and the current branch) all move to HEAD.
set -eu
cd "$(git rev-parse --show-toplevel)"
taken() {
    git rev-parse -q --verify "refs/tags/$1" >/dev/null ||
        git ls-remote --exit-code --tags origin "refs/tags/$1" >/dev/null 2>&1
}
next() {
    if tag=$(git describe --tags --exact-match --match 'v[0-9]*' --exclude '*-*' HEAD 2>/dev/null); then
        echo "$tag"
        return
    fi
    base=$(git describe --tags --abbrev=0 --match 'v[0-9]*' --exclude '*-*' HEAD)
    tag=$(echo "$base" | awk -F. -v kind="$1" '{ if (kind == "minor") { $2++; $3 = 0 } else { $3++ } print $1 "." $2 "." $3 }')
    while taken "$tag"; do
        tag=$(echo "$tag" | awk -F. '{ $3++; print $1 "." $2 "." $3 }')
    done
    echo "$tag"
}
push() {
    tag=$1
    git diff-index --quiet HEAD -- || { echo "ship: commit or stash your changes first" >&2; exit 1; }
    refs=
    for branch in ${RELEASE_BRANCHES:-dev $(git branch --show-current)}; do
        case " $refs " in *" HEAD:refs/heads/$branch "*) ;; *) refs="$refs HEAD:refs/heads/$branch" ;; esac
    done
    created=
    if ! git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
        git tag -a "$tag" -m "$tag"
        created=1
    fi
    if [ "$(git rev-parse "$tag^{commit}")" != "$(git rev-parse HEAD)" ]; then
        echo "ship: $tag already names another commit" >&2
        exit 1
    fi
    # shellcheck disable=SC2086 # refs is a list of refspecs
    # A detached push must never wait on a keychain or password prompt nobody can see.
    if ! GIT_TERMINAL_PROMPT=0 git -c credential.helper= -c 'credential.helper=!gh auth git-credential' \
        push --atomic origin $refs "refs/tags/$tag"; then
        [ -z "$created" ] || git tag -d "$tag" >/dev/null
        echo "ship: push failed, so $tag was not published" >&2
        exit 1
    fi
    echo "ship: pushed $tag to$refs"
}
case ${1:-} in
next) next "${2:-patch}" ;;
push)
    case ${2:-patch} in
    patch | minor) push "$(next "${2:-patch}")" ;;
    *) push "$2" ;;
    esac
    ;;
*)
    echo "usage: scripts/ship.sh next [patch|minor] | push [patch|minor|TAG]" >&2
    exit 2
    ;;
esac
