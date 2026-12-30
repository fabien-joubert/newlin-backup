#!/bin/sh
# A private, temporary MinIO server. No external bucket or credentials needed.
set -eu
cd "$(dirname "$0")/.."
umask 077
work=$(mktemp -d)
pid=
cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
port=$(python3 -c 'import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1",0))
    print(sock.getsockname()[1])')
export STEADY_TEST_S3_ENDPOINT="http://127.0.0.1:$port"
export STEADY_TEST_S3_BUCKET=steady-qualification STEADY_TEST_S3_REGION=us-east-1
export STEADY_TEST_S3_KEY=steady-local
STEADY_TEST_S3_SECRET=$(openssl rand -hex 24)
export STEADY_TEST_S3_SECRET
unset STEADY_TEST_S3_TOKEN STEADY_TEST_S3_DENIED_KEY STEADY_TEST_S3_DENIED_SECRET STEADY_TEST_S3_DENIED_TOKEN
HOME="$work" MINIO_ROOT_USER="$STEADY_TEST_S3_KEY" MINIO_ROOT_PASSWORD="$STEADY_TEST_S3_SECRET" MINIO_BROWSER=off \
    "${MINIO_BIN:-minio}" server --address "127.0.0.1:$port" "$work/data" > "$work/server.log" 2>&1 &
pid=$!
tries=0
until curl -q --noproxy '*' -fs "$STEADY_TEST_S3_ENDPOINT/minio/health/ready" >/dev/null; do
    tries=$((tries+1))
    if [ "$tries" -gt 40 ] || ! kill -0 "$pid" 2>/dev/null; then
        echo 'Local MinIO failed to start. Check MINIO_BIN and free disk space.' >&2
        exit 1
    fi
    sleep 1
done
printf 'user = "%s:%s"\n' "$STEADY_TEST_S3_KEY" "$STEADY_TEST_S3_SECRET" | \
    curl -q --noproxy '*' --config - --aws-sigv4 aws:amz:us-east-1:s3 -fsS -X PUT \
    "$STEADY_TEST_S3_ENDPOINT/$STEADY_TEST_S3_BUCKET"
cargo test --locked --release --features s3 --lib s3::tests::live_s3 -- --ignored --exact --nocapture
