#!/bin/sh
# Derives the next release from the Conventional Commits since the last v* tag.
#
#   scripts/release.sh version   prints the next version, e.g. 0.2.0
#   scripts/release.sh notes     prints Markdown release notes
#
# Start at 0.1.0. Breaking changes bump the minor until we explicitly ship 1.0.0,
# then the major. Features bump the minor and everything else bumps the patch.
set -eu

last_tag=$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || true)
range=${last_tag:+$last_tag..}HEAD

is_breaking() { # $1: subject, $2: body
	case $1 in *!:*) return 0 ;; esac
	printf '%s\n' "$2" | grep -q '^BREAKING[ -]CHANGE:'
}

# Prints "<kind> <sha> <subject>" per commit; kind is breaking, feat, fix or other.
classified() {
	git log --no-merges --format='%h' "$range" | while read -r sha; do
		subject=$(git log -1 --format=%s "$sha")
		body=$(git log -1 --format=%b "$sha")
		if is_breaking "$subject" "$body"; then kind=breaking
		else
			case $subject in
			feat:* | feat\(*) kind=feat ;;
			fix:* | fix\(* | perf:* | perf\(*) kind=fix ;;
			*) kind=other ;;
			esac
		fi
		printf '%s %s %s\n' "$kind" "$sha" "$subject"
	done
}

next_version() {
	if [ -z "$last_tag" ]; then
		echo 0.1.0
		return
	fi
	kinds=$(classified | cut -d' ' -f1)
	IFS=. read -r major minor patch <<EOF
${last_tag#v}
EOF
	if printf '%s\n' "$kinds" | grep -qx breaking; then
		if [ "$major" -eq 0 ]; then bump='minor'; else bump='major'; fi
	elif printf '%s\n' "$kinds" | grep -qx feat; then
		bump='minor'
	else
		bump='patch'
	fi
	case $bump in
	major) echo "$((major + 1)).0.0" ;;
	minor) echo "$major.$((minor + 1)).0" ;;
	patch) echo "$major.$minor.$((patch + 1))" ;;
	esac
}

section() { # $1: kind, $2: heading
	lines=$(printf '%s\n' "$all" | awk -v k="$1" '$1 == k { $1 = ""; sub(/^ /, ""); sha = $1; $1 = ""; sub(/^ /, ""); print "- " $0 " (" sha ")" }')
	[ -n "$lines" ] && printf '## %s\n\n%s\n\n' "$2" "$lines"
	return 0
}

notes() {
	if [ -z "$last_tag" ]; then
		cat <<'EOF'
Miso is a keyboard-first coding agent for the terminal. Start an interactive
session with `miso` or ask one question from a script with `miso -p "How do I run the tests?"`.

This first release includes session resume, plan review, shell approvals and
support for skills, subagents and MCP servers. Configuration, session formats
and CLI flags can change between minor releases while Miso is on 0.x.

[Install and get started](https://github.com/martinffx/miso/blob/v0.1.0/README.md#install)
EOF
		return
	fi
	all=$(classified)
	section breaking 'Breaking changes'
	section feat 'Features'
	section fix 'Fixes'
	section other 'Other changes'
}

case ${1-} in
version) next_version ;;
notes) notes ;;
*)
	echo "usage: $0 version|notes" >&2
	exit 2
	;;
esac
