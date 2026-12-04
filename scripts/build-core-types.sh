#!/usr/bin/env bash
# Assembles the @spacedrive/core-types package from generator output.
#
# usage: build-core-types.sh <types-dir> <fixtures-dir|-> <out-dir> <version> <sha>
#
# <types-dir> holds the types.ts that `generate_typescript_types --out` wrote.
# The package is type-checked and compiled with tsc here, so the check that a
# generated file is valid TypeScript needs no JS files in the repository.

set -euo pipefail

if [ "$#" -ne 5 ]; then
	echo "usage: $0 <types-dir> <fixtures-dir|-> <out-dir> <version> <sha>" >&2
	exit 2
fi

types_dir=$(realpath "$1")
out_dir=$3
version=$4
sha=$5

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
template="$root/.github/core-types"

if [ "$2" = "-" ]; then
	fixtures_dir=""
else
	fixtures_dir=$(realpath "$2")
fi

if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
	echo "not a semver version: $version" >&2
	exit 2
fi

if [ ! -f "$types_dir/types.ts" ]; then
	echo "no types.ts in $types_dir" >&2
	exit 2
fi
if [ -n "$fixtures_dir" ] && [ ! -f "$fixtures_dir/backend_events.json" ]; then
	echo "no backend_events.json in $fixtures_dir" >&2
	exit 2
fi

# Never clear a directory the caller already uses.
if [ -e "$out_dir" ]; then
	if ! existing=$(ls -A "$out_dir"); then
		echo "cannot list output directory: $out_dir" >&2
		exit 2
	fi
	if [ -n "$existing" ]; then
		echo "output directory is not empty: $out_dir" >&2
		exit 2
	fi
fi
mkdir -p "$out_dir/src"
out_dir=$(realpath "$out_dir")

cp "$types_dir/types.ts" "$out_dir/src/types.ts"
cp "$template/tsconfig.json" "$template/README.md" "$out_dir/"
cp "$root/LICENSE" "$root/NOTICE" "$out_dir/"

cat > "$out_dir/src/meta.ts" <<EOF
export const CORE_VERSION = "$version";
export const CORE_SHA = "$sha";
EOF

cat > "$out_dir/src/index.ts" <<'EOF'
export * from "./types.js";
export * from "./meta.js";
EOF

if [ -n "$fixtures_dir" ]; then
	mkdir -p "$out_dir/fixtures"
	cp "$fixtures_dir/backend_events.json" "$out_dir/fixtures/"
fi

version="$version" node -e '
	const fs = require("fs");
	const pkg = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
	pkg.version = process.env.version;
	if (!fs.existsSync(process.argv[3] + "/fixtures")) {
		delete pkg.exports["./fixtures/backend_events.json"];
		pkg.files = pkg.files.filter((f) => f !== "fixtures");
	}
	fs.writeFileSync(process.argv[2], JSON.stringify(pkg, null, "\t") + "\n");
' "$template/package.json" "$out_dir/package.json" "$out_dir"

(cd "$out_dir" && npx --yes --package typescript@5.9 tsc -p tsconfig.json)

rm -rf "$out_dir/src" "$out_dir/tsconfig.json"
echo "Built @spacedrive/core-types@$version in $out_dir"
