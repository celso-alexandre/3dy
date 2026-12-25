#!/usr/bin/env bash
set -euo pipefail

DIST=$(realpath "$1") TAG=$2 KEY=$3 OUT=$(realpath -m "$4")
OWNER=${GITHUB_REPOSITORY%%/*} NAME=${GITHUB_REPOSITORY#*/}
SITE="https://$OWNER.github.io/$NAME"
RELEASE="https://github.com/$GITHUB_REPOSITORY/releases/download/$TAG/"
shopt -s nullglob
packages=("$DIST"/rpm-fc*/*.rpm)
[ ${#packages[@]} -gt 0 ] || { echo "no packages in $DIST/rpm-fc<N>/" >&2; exit 1; }

mkdir -p "$OUT/rpm"
gpg --batch --armor --export "$KEY" >"$OUT/KEY.gpg"
[ -s "$OUT/KEY.gpg" ] || { echo "no key $KEY" >&2; exit 1; }
rpmsign --define "_gpg_name $KEY" --addsign "${packages[@]}"
rpm --import "$OUT/KEY.gpg"
rpm -K "${packages[@]}"
for folder in "$DIST"/rpm-fc*/; do
    place=$OUT/rpm/$(basename "$folder" | sed 's/^rpm-fc//')
    mkdir -p "$place"
    createrepo_c --baseurl "$RELEASE" --outputdir "$place" "$folder"
    gpg --batch --yes --armor --detach-sign -u "$KEY" "$place/repodata/repomd.xml"
done
cat >"$OUT/3dy.repo" <<REPO
[3dy]
name=3dy ($GITHUB_REPOSITORY)
baseurl=$SITE/rpm/\$releasever
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$SITE/KEY.gpg
metadata_expire=6h
skip_if_unavailable=1
REPO
