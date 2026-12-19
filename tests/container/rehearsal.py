"""Manual fork CI only. Exercise two offline containers and a fresh daemon-named volume."""
import hashlib
import json
import os
import platform
import re
import secrets
import subprocess
import tempfile
import time
import tomllib
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
STATE = "/var/lib/mijia-geek-mcp"
BIN = "/usr/local/bin/mijia-geek-mcp"
DOCS = "/usr/share/doc/mijia-geek-mcp"
PENDING = "pending/pending-writes.json"
PORT = 43790
URL = f"http://127.0.0.1:{PORT}"
LABEL = "org.mijia-geek.rehearsal"


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def hosted_arch():
    env = os.environ
    require(env.get("GITHUB_ACTIONS") == "true"
            and env.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and env.get("GITHUB_EVENT_NAME") == "workflow_dispatch"
            and env.get("GITHUB_REPOSITORY") == "lazyalex616/mijia-geek-mcp"
            and env.get("GITHUB_REF") == "refs/heads/refactor/remove-web",
            "Only available in the fork's manual hosted rehearsal")
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine())
    require(platform.system() == "Linux" and arch and arch == env.get("EXPECTED_ARCH"),
            "Expected a matching native Linux runner")
    return arch


class Rehearsal:
    def __init__(self, scratch, arch):
        self.arch = arch
        self.scratch = scratch
        self.nonce = secrets.token_hex(20)
        self.label = f"{LABEL}={self.nonce}"
        self.token = secrets.token_hex(24)

    def docker(self, *args, stdin=None, timeout=60, env=None):
        # No inherited Docker context, registry configuration, proxies or gateway settings.
        result = subprocess.run(
            ["docker", "--host", "unix:///var/run/docker.sock", "--config", str(self.scratch), *args],
            cwd=ROOT, input=stdin, stdout=subprocess.PIPE, timeout=timeout,
            env={"PATH": os.environ["PATH"], "HOME": str(self.scratch),
                 "DOCKER_BUILDKIT": "1", **(env or {})},
        )
        require(result.returncode == 0, f"Docker {args[0]} failed")
        return result.stdout

    def inspect(self, kind, name):
        return json.loads(self.docker(kind, "inspect", name))[0]

    def build(self):
        # Render the checked-in Compose file without loading deploy/.env or starting its services.
        env_file = self.scratch / "empty.env"
        env_file.touch(exist_ok=False)
        for target, tag in [("", "local"), ("native", "native")]:
            config = json.loads(self.docker(
                "compose", "--env-file", str(env_file), "-f", "deploy/docker-compose.yml",
                "config", "--format", "json",
                env={"MCP_BUILD_TARGET": target, "MCP_AUTH_TOKEN": self.token,
                     "MCP_ALLOWED_HOSTS": "127.0.0.1"},
            ))
            service = config["services"]["oh-my-sage-mcp"]
            require(service["build"]["target"] == (target or "legacy")
                    and service["image"] == f"oh-my-sage-mcp:{tag}"
                    and service["environment"]["OH_MY_SAGE_STATE_DIR"] == STATE
                    and any(v["type"] == "volume" and v["source"] == "mijia-state"
                            and v["target"] == STATE for v in service["volumes"]),
                    "Unexpected Compose target, image or persistent state")
        iid = self.scratch / "image-id"
        self.docker("build", "--target", "native", "--platform", f"linux/{self.arch}",
                    "--iidfile", str(iid), ".", timeout=2700)
        image = self.inspect("image", iid.read_text().strip())
        require(image["Os"] == "linux" and image["Architecture"] == self.arch
                and image["Config"]["User"] == "1000:1000", "Unexpected image platform or user")
        self.image = image["Id"]
        require(re.fullmatch(r"sha256:[0-9a-f]{64}", self.image), "Missing immutable image ID")

    def check_volume(self):
        require(re.fullmatch("[0-9a-f]{64}", self.volume), "Expected a daemon-generated volume ID")
        v = self.inspect("volume", self.volume)
        require(v["Name"] == self.volume and v["Driver"] == "local" and not v.get("Options")
                and v["Labels"].get(LABEL) == self.nonce, "Refusing an unrelated volume")

    @contextmanager
    def fresh_volume(self):
        # No volume name is ever supplied by the caller. Never prune, force or use Compose down.
        self.volume = self.docker("volume", "create", "--driver", "local", "--label",
                                  self.label).decode().strip()
        try:
            self.check_volume()
            yield
        finally:
            self.check_volume()
            self.docker("volume", "rm", self.volume)

    def check_container(self):
        require(re.fullmatch("[0-9a-f]{64}", self.cid), "Expected a full container ID")
        info = self.inspect("container", self.cid)
        require(info["Id"] == self.cid and info["Config"]["Labels"].get(LABEL) == self.nonce
                and info["Image"] == self.image and info["HostConfig"]["NetworkMode"] == "none"
                and len(info["Mounts"]) == 1 and info["Mounts"][0].get("Name") == self.volume
                and info["Mounts"][0]["Destination"] == STATE, "Refusing an unrelated container")
        return info["State"]

    @contextmanager
    def instance(self):
        self.check_volume()
        self.cid = self.docker(
            "container", "create", "--pull", "never", "--label", self.label, "--network", "none",
            "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
            "--mount", f"type=volume,source={self.volume},target={STATE}",
            "--health-interval", "1s", "--health-start-period", "1s", "--health-retries", "10",
            "-e", "GATEWAY_URL=", "-e", f"MCP_HTTP_PORT={PORT}", "-e", "MCP_ALLOWED_HOSTS=127.0.0.1",
            "-e", f"MCP_AUTH_TOKEN={self.token}", self.image,
        ).decode().strip()
        try:
            self.check_container()
            self.docker("container", "start", self.cid)
            deadline = time.monotonic() + 45
            while True:
                state = self.check_container()
                require(state["Running"] and time.monotonic() < deadline, "Health check timed out")
                if state["Health"]["Status"] == "healthy":
                    break
                time.sleep(1)
            yield
        finally:
            if self.check_container()["Running"]:
                self.docker("container", "stop", "--time", "20", self.cid)
            state = self.check_container()
            self.docker("container", "rm", self.cid)
            require(state["Status"] == "exited" and state["ExitCode"] == 0 and not state["OOMKilled"],
                    "Expected graceful SIGTERM shutdown with exit status 0")

    def execute(self, *args, stdin=None):
        return self.docker("exec", "-i", self.cid, *args, stdin=stdin)

    def call(self, tool, **arguments):
        # The CLI speaks MCP to PID 1 over loopback. No gateway or external HTTP route exists.
        return json.loads(self.docker(
            "exec", "-e", f"OH_MY_SAGE_URL={URL}/mcp", "-e", f"OH_MY_SAGE_TOKEN={self.token}",
            self.cid, BIN, "rules", "call", tool, json.dumps(arguments),
        ))

    def verify(self, version):
        self.execute("sh", "-ec", """
            test "$(id -u):$(id -g)" = 1000:1000
            test "$(awk '/^Uid:/ {print $2}' /proc/1/status)" = 1000
            test "$(stat -c '%u:%g:%a' "$OH_MY_SAGE_STATE_DIR")" = 1000:1000:700
            for command in node nodejs npm npx; do
                if command -v "$command" >/dev/null; then exit 1; fi
            done
            cd /usr/local/bin || exit 1
            sha256sum -c /usr/share/doc/mijia-geek-mcp/SHA256SUMS
        """)
        require(self.execute(BIN, "--version").decode().strip() == version, "Wrong native version")
        require(self.execute("cat", f"{DOCS}/LICENSE") == (ROOT / "LICENSE").read_bytes(), "License mismatch")
        curl = ("curl", "--noproxy", "*", "--max-time", "4", "-sS")
        require(json.loads(self.execute(*curl, "-f", f"{URL}/healthz")) == {"ok": True, "connected": False},
                "Expected disconnected health")
        require(self.execute(*curl, "-o", "/dev/null", "-w", "%{http_code}", f"{URL}/mcp") == b"401",
                "MCP endpoint accepted a missing token")
        require(self.call("mijia_status")["connected"] is False, "Unexpected gateway session")

    def snapshot(self):
        docs = []
        for path in ("graph-drafts.json", PENDING):
            file = f"{STATE}/{path}"
            require(self.execute("stat", "-c", "%u:%g:%a", file).strip() == b"1000:1000:600",
                    "Unexpected document owner or permissions")
            data = self.execute("cat", file)
            require(self.token.encode() not in data and b'"passcode"' not in data, "Unexpected saved credential")
            docs.append(data)
        return docs

    def run(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
        pending = (ROOT / "tests/fixtures/hub/pending.json").read_bytes()
        require(len(json.loads(pending)) == 1, "Expected one synthetic pending operation")
        self.build()
        with self.fresh_volume():
            with self.instance():
                self.verify(version)
                digest = self.execute("sha256sum", BIN).decode().split()[0]
                draft = self.call("mijia_graph_draft_begin", name="Synthetic replacement")["draftId"]
                node = {"id": "start", "type": "onLoad", "cfg": {}, "inputs": {},
                        "outputs": {"output": []}, "props": {}}
                require(self.call("mijia_graph_draft_append", draftId=draft, nodes=[node])["appended"] == 1,
                        "Draft append failed")
                # Synthetic recovery evidence only. Never request a hub write to manufacture a receipt.
                self.execute("sh", "-ec", """
                    set -C
                    umask 077
                    cd "$OH_MY_SAGE_STATE_DIR" || exit 1
                    mkdir -p pending
                    cat > pending/pending-writes.json
                """, stdin=pending)
                before = self.snapshot()
                require(before[1] == pending, "Pending fixture mismatch")
            with self.instance():
                self.verify(version)
                require(self.snapshot() == before, "Replacement changed persisted bytes")
                status = self.call("mijia_graph_draft_status", draftId=draft)
                require(status["status"] == "building" and status["nodeIds"] == ["start"],
                        "Nonexpired draft not restored")
                require(self.call("mijia_graph_draft_append", draftId=draft, nodes=[node])["appended"] == 0,
                        "Duplicate append changed the draft")
                require(self.snapshot()[1] == pending, "Draft edit changed pending operations")
        report = (f"Linux {self.arch}, version {version} — two healthy non-root containers, "
                  f"clean stops, disconnected MCP and persistent state verified.\n\n"
                  f"Image `{self.image}`  \nExecutable SHA-256 `{digest}`  \n"
                  f"Pending fixture SHA-256 `{hashlib.sha256(pending).hexdigest()}`\n")
        with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
            summary.write(report)


if __name__ == "__main__":
    architecture = hosted_arch()
    with tempfile.TemporaryDirectory(prefix="mijia-native-") as directory:
        Rehearsal(Path(directory), architecture).run()
