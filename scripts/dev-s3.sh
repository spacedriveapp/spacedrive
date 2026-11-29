#!/usr/bin/env bash
# Starts a local S3-compatible server for the bucket and backup test suites.
#
#   scripts/dev-s3.sh [minio|seaweedfs] [--github-env]
#
# Both servers get a versioned bucket (spacedrive-test) and a plain one
# (spacedrive-test-plain). Bucket moves and deletes need versions; garbage
# collection tests use the plain bucket so delete markers never hide what a
# delete did. The script prints the SD_TEST_S3_* variables the suites read,
# or appends them to $GITHUB_ENV with --github-env. Images are pinned by
# digest so CI and a laptop run the same server build.
#
# MinIO no longer publishes official images, so this uses Chainguard's
# build of it. It runs in erasure mode over four volumes, because single-drive
# MinIO cannot version a bucket.
set -euo pipefail

server="${1:-minio}"
github_env=false
[[ "${2:-}" == "--github-env" ]] && github_env=true

MINIO_IMAGE="cgr.dev/chainguard/minio@sha256:fdbc0d5b977a24ad86a8525f49c6bec64fe869742f92b9009957e67f80729ae4"
SEAWEEDFS_IMAGE="chrislusf/seaweedfs:4.55@sha256:7ca46aeae2f223b37e5d91593c17ab37738eec6df6ab69b48a0487f7643342b9"

bucket="spacedrive-test"
plain="spacedrive-test-plain"
versioning='<VersioningConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Status>Enabled</Status></VersioningConfiguration>'

case "$server" in
minio)
	name="sd-test-minio"
	port=9000
	access="minioadmin"
	secret="minioadmin"
	docker rm -f "$name" >/dev/null 2>&1 || true
	docker run -d --name "$name" --user 0 -p "$port:9000" \
		-v "$name-1:/data1" -v "$name-2:/data2" -v "$name-3:/data3" -v "$name-4:/data4" \
		-e MINIO_ROOT_USER="$access" -e MINIO_ROOT_PASSWORD="$secret" \
		"$MINIO_IMAGE" server '/data{1...4}' >/dev/null
	auth=(--aws-sigv4 "aws:amz:us-east-1:s3" --user "$access:$secret")
	;;
seaweedfs)
	name="sd-test-seaweedfs"
	port=8333
	# With no identities configured SeaweedFS accepts any credentials.
	access="test"
	secret="test"
	docker rm -f "$name" >/dev/null 2>&1 || true
	docker run -d --name "$name" -p "$port:8333" "$SEAWEEDFS_IMAGE" server -s3 >/dev/null
	auth=()
	;;
*)
	echo "unknown server: $server (expected minio or seaweedfs)" >&2
	exit 2
	;;
esac

endpoint="http://127.0.0.1:$port"
for _ in $(seq 1 60); do
	curl -sf ${auth[@]+"${auth[@]}"} -X PUT "$endpoint/$bucket" >/dev/null 2>&1 && break
	curl -sf ${auth[@]+"${auth[@]}"} "$endpoint/$bucket" >/dev/null 2>&1 && break
	sleep 1
done
curl -sf ${auth[@]+"${auth[@]}"} "$endpoint/$bucket" >/dev/null
curl -sf ${auth[@]+"${auth[@]}"} -X PUT "$endpoint/$bucket?versioning" -d "$versioning" >/dev/null
curl -sf ${auth[@]+"${auth[@]}"} -X PUT "$endpoint/$plain" >/dev/null 2>&1 || true
curl -sf ${auth[@]+"${auth[@]}"} "$endpoint/$plain" >/dev/null

vars=(
	"SD_TEST_S3_ENDPOINT=$endpoint"
	"SD_TEST_S3_BUCKET=$bucket"
	"SD_TEST_S3_PLAIN_BUCKET=$plain"
	"SD_TEST_S3_ACCESS_KEY=$access"
	"SD_TEST_S3_SECRET_KEY=$secret"
	"SD_REQUIRE_S3=1"
)
if $github_env; then
	printf '%s\n' "${vars[@]}" >>"$GITHUB_ENV"
else
	echo "$server is up at $endpoint. Export these to run the suites:"
	printf 'export %s\n' "${vars[@]}"
	echo "Stop it with: docker rm -f $name"
fi
