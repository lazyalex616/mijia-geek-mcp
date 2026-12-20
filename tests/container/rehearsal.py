"""Rehearse two offline containers with a new, daemon-named volume.

The default entry point is restricted to the fork's manual hosted CI job.
For an isolated Ubuntu snapshot, run from its src directory with
--local-isolated --arch amd64|arm64 --image-id sha256:<full local image ID>.
Only on an amd64 host, add --emulated-arm64 to exercise a dedicated arm64
image that carries its own QEMU interpreter. This is not native ARM evidence.
Local mode never builds, pulls, tags or removes an image.
"""
import argparse
import hashlib
import json
import os
import platform
import re
import secrets
import stat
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
QEMU = "/usr/local/libexec/qemu-aarch64-static"
EMULATED_HEALTH = ["CMD", QEMU, "/usr/bin/curl", "--noproxy", "*", "-fsS",
                   "--max-time", "3", f"{URL}/healthz"]
LABEL = "org.mijia-geek.rehearsal"
SOCKET = Path("/var/run/docker.sock")
IMAGE_ID = re.compile(r"sha256:[0-9a-f]{64}")


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def hosted_arch():
    env = os.environ
    require(env.get("GITHUB_ACTIONS") == "true"
            and env.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and (env.get("GITHUB_EVENT_NAME") == "workflow_dispatch"
                 or (env.get("GITHUB_EVENT_NAME") == "push" and env.get("EXPLICIT_REHEARSAL") == "true"))
            and env.get("GITHUB_REPOSITORY") == "lazyalex616/mijia-geek-mcp"
            and env.get("GITHUB_REF") == "refs/heads/refactor/remove-web",
            "Only available in the fork's manual hosted rehearsal")
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine())
    require(platform.system() == "Linux" and arch and arch == env.get("EXPECTED_ARCH"),
            "Expected a matching native Linux runner")
    return arch


def local_snapshot(arch, image_id, emulated_arm64=False):
    require(arch and image_id and IMAGE_ID.fullmatch(image_id),
            "Local mode requires --arch and a complete sha256: image ID")
    require(not os.environ.get("GITHUB_ACTIONS") and platform.system() == "Linux"
            and platform.freedesktop_os_release().get("ID") == "ubuntu",
            "Local mode requires an isolated Ubuntu host outside CI")
    if emulated_arm64:
        require(platform.machine() == "x86_64" and arch == "arm64",
                "Explicit arm64 emulation requires an amd64 host and --arch arm64")
    else:
        require({"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine()) == arch,
                "The requested architecture must match the native host")
    folder = ROOT.parent
    require(folder.parent == Path("/var/tmp")
            and re.fullmatch(r"(?:mijia-accept|geek-ship)-[A-Za-z0-9]{8,32}", folder.name)
            and ROOT.name == "src" and Path.cwd() == ROOT
            and Path(__file__).absolute() == ROOT / "tests/container/rehearsal.py",
            "Run only in a dedicated temporary acceptance snapshot")
    owner = os.geteuid()
    if owner == 0 and os.environ.get("SUDO_UID"):
        owner = int(os.environ["SUDO_UID"])
    require(folder.stat().st_uid == owner and not folder.stat().st_mode & 0o077
            and ROOT.stat().st_uid in {owner, os.geteuid()} and not ROOT.stat().st_mode & 0o022,
            "The temporary acceptance directory must be private and owned by this operator")
    require(SOCKET.resolve(strict=True) == Path("/run/docker.sock")
            and stat.S_ISSOCK(SOCKET.lstat().st_mode) and SOCKET.stat().st_uid == 0
            and not SOCKET.stat().st_mode & stat.S_IWOTH,
            "Expected a local system Docker socket")
    return folder


class Rehearsal:
    def __init__(self, scratch, arch, image_id=None, emulated_arm64=False):
        require(not emulated_arm64 or (arch == "arm64" and image_id),
                "Emulation requires a prebuilt local arm64 image")
        self.emulated_arm64 = emulated_arm64
        self.prefix = [QEMU] if emulated_arm64 else []
        self.arch = arch
        self.scratch = scratch
        self.prebuilt = image_id
        self.nonce = secrets.token_hex(20)
        self.label = f"{LABEL}={self.nonce}"
        self.token = secrets.token_hex(24)

    def docker(self, *args, stdin=None, timeout=60, env=None):
        # No inherited Docker context, registry configuration, proxies or gateway settings.
        path = "/usr/bin:/bin" if self.prebuilt else os.environ["PATH"]
        try:
            result = subprocess.run(
                ["docker", "--host", f"unix://{SOCKET}", "--config", str(self.scratch), *args],
                cwd=ROOT, input=stdin, stdout=subprocess.PIPE, timeout=timeout,
                env={"PATH": path, "HOME": str(self.scratch), "TMPDIR": str(self.scratch),
                     "DOCKER_BUILDKIT": "1", **(env or {})},
            )
        except subprocess.TimeoutExpired:
            raise RuntimeError(f"Docker {args[0]} timed out") from None
        require(result.returncode == 0, f"Docker {args[0]} failed")
        return result.stdout

    def inspect(self, kind, name):
        return json.loads(self.docker(kind, "inspect", name))[0]

    def prepare_image(self):
        daemon = self.docker("version", "--format", "{{.Server.Os}}/{{.Server.Arch}}")
        host_arch = "amd64" if self.emulated_arm64 else self.arch
        require(daemon.decode().strip() == f"linux/{host_arch}", "Unexpected Docker daemon platform")
        # Render the checked-in Compose file without loading deploy/.env or starting its services.
        env_file = self.scratch / "empty.env"
        env_file.touch(exist_ok=False)
        for image, expected in [("", "mijia-geek-mcp:native"), ("test:local", "test:local")]:
            config = json.loads(self.docker(
                "compose", "--env-file", str(env_file), "-f", "deploy/docker-compose.yml",
                "config", "--format", "json",
                env={"MCP_LOCAL_IMAGE": image, "MCP_AUTH_TOKEN": self.token,
                     "MCP_ALLOWED_HOSTS": "127.0.0.1"},
            ))
            service = config["services"]["oh-my-sage-mcp"]
            require(service["build"]["target"] == "native"
                    and service["image"] == expected
                    and service["environment"]["OH_MY_SAGE_STATE_DIR"] == STATE
                    and any(v["type"] == "volume" and v["source"] == "mijia-state"
                            and v["target"] == STATE for v in service["volumes"]),
                    "Unexpected Compose target, image or persistent state")
        image_id = self.prebuilt
        if image_id is None:
            iid = self.scratch / "image-id"
            self.docker("build", "--target", "native", "--platform", f"linux/{self.arch}",
                        "--iidfile", str(iid), ".", timeout=2700)
            image_id = iid.read_text().strip()
        require(IMAGE_ID.fullmatch(image_id), "Missing immutable image ID")
        image = self.inspect("image", image_id)
        require(image["Os"] == "linux" and image["Architecture"] == self.arch
                and image["Config"]["User"] == "1000:1000", "Unexpected image platform or user")
        self.image = image["Id"]
        require(IMAGE_ID.fullmatch(self.image) and (not self.prebuilt or self.image == image_id),
                "Unexpected local image ID")
        config = image["Config"]
        require(config["Entrypoint"] == [*self.prefix, BIN] and config["Cmd"] == ["--http"]
                and not config.get("Volumes") and config.get("StopSignal", "SIGTERM") == "SIGTERM"
                and (config.get("Healthcheck") or {}).get("Test", [])[:1] in (["CMD"], ["CMD-SHELL"])
                and f"OH_MY_SAGE_STATE_DIR={STATE}" in config["Env"],
                "Expected a native service image with health checks and no extra volumes")
        if self.emulated_arm64:
            require(config["Healthcheck"]["Test"] == EMULATED_HEALTH,
                    "Expected the explicit in-image QEMU loopback health check")

    def check_volume(self):
        require(re.fullmatch("[0-9a-f]{64}", self.volume), "Expected a daemon-generated volume ID")
        v = self.inspect("volume", self.volume)
        require(v["Name"] == self.volume and v["Driver"] == "local" and v["Scope"] == "local"
                and not v.get("Options")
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
        return info

    def check_isolation(self):
        info = self.check_container()
        host = info["HostConfig"]
        mount = info["Mounts"][0]
        require(info["Config"]["User"] == "1000:1000" and host["ReadonlyRootfs"]
                and not host["Privileged"] and not host.get("CapAdd") and "ALL" in host["CapDrop"]
                and any(opt in {"no-new-privileges", "no-new-privileges=true"}
                        for opt in host["SecurityOpt"])
                and mount["Type"] == "volume" and mount["Driver"] == "local" and mount["RW"],
                "Unexpected container privilege or writable mount")
        # EXPOSE metadata is fine. Port bindings, publishing and attached networks are not.
        network = info.get("NetworkSettings") or {}
        require(not host["PublishAllPorts"] and not host.get("PortBindings")
                and not any((network.get("Ports") or {}).values())
                and set(network.get("Networks") or {}) <= {"none"},
                "Container must be offline with no published ports")
        if self.emulated_arm64:
            require(info["Path"] == QEMU and info["Args"] == [BIN, "--http"]
                    and info["Config"]["Healthcheck"]["Test"] == EMULATED_HEALTH,
                    "Unexpected emulated process or health command")
        return info["State"]

    @contextmanager
    def instance(self):
        self.check_volume()
        target = ["--platform", "linux/arm64"] if self.emulated_arm64 else []
        self.cid = self.docker(
            "container", "create", "--pull", "never", "--label", self.label, "--network", "none",
            *target,
            "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
            "--mount", f"type=volume,source={self.volume},target={STATE}",
            "--health-interval", "1s", "--health-start-period", "1s", "--health-retries", "10",
            "-e", "GATEWAY_URL=", "-e", f"MCP_HTTP_PORT={PORT}", "-e", "MCP_ALLOWED_HOSTS=127.0.0.1",
            "-e", "MCP_HTTP_HOST=127.0.0.1", "-e", "NO_PROXY=*", "-e", "no_proxy=*",
            "-e", f"MCP_AUTH_TOKEN={self.token}", self.image,
        ).decode().strip()
        started = False
        try:
            self.check_isolation()
            self.docker("container", "start", self.cid)
            started = True
            deadline = time.monotonic() + 45
            while True:
                state = self.check_isolation()
                require(state["Running"] and time.monotonic() < deadline, "Health check timed out")
                if state["Health"]["Status"] == "healthy":
                    break
                time.sleep(1)
            yield
        finally:
            if self.check_container()["State"]["Running"]:
                self.docker("container", "stop", "--time", "20", self.cid)
            state = self.check_container()["State"]
            self.docker("container", "rm", self.cid)
            if started:
                require(state["Status"] == "exited" and state["ExitCode"] == 0 and not state["OOMKilled"],
                        "Expected graceful SIGTERM shutdown with exit status 0")

    def execute(self, program, *args, stdin=None, workdir=None):
        options = ["--workdir", workdir] if workdir else []
        if self.emulated_arm64 and program != BIN:
            require(program in {"cat", "curl", "head", "id", "mkdir", "sh", "sha256sum", "stat", "tee"},
                    "Unexpected emulated utility")
            program = f"/usr/bin/{program}"
        return self.docker("exec", "-i", *options, self.cid, *self.prefix, program, *args, stdin=stdin)

    def call(self, tool, **arguments):
        # The CLI speaks MCP to PID 1 over loopback. No gateway or external HTTP route exists.
        return json.loads(self.docker(
            "exec", "-e", f"OH_MY_SAGE_URL={URL}/mcp", "-e", f"OH_MY_SAGE_TOKEN={self.token}",
            self.cid, *self.prefix, BIN, "rules", "call", tool, json.dumps(arguments),
        ))

    def verify_emulation(self):
        # e_machine: EM_AARCH64=183, EM_X86_64=62. Check the actual programs
        # independently of the architecture recorded on the image manifest.
        for path, machine in ((BIN, 183), ("/usr/bin/curl", 183), (QEMU, 62)):
            elf = self.execute("head", "-c", "64", path)
            require(len(elf) == 64 and elf[:7] == b"\x7fELF\x02\x01\x01"
                    and int.from_bytes(elf[16:18], "little") in (2, 3)
                    and int.from_bytes(elf[18:20], "little") == machine,
                    f"Unexpected ELF architecture: {path}")
        require(self.execute("id", "-u").strip() == self.execute("id", "-g").strip() == b"1000",
                "Expected UID and GID 1000")
        status = self.execute("cat", "/proc/1/status")
        for field in (b"Uid", b"Gid"):
            row = next((line for line in status.splitlines() if line.startswith(field + b":")), b"")
            require(row.split()[1:] == [b"1000"] * 4, "Unexpected PID 1 credentials")
        require(self.execute("stat", "-c", "%u:%g:%a", STATE).strip() == b"1000:1000:700",
                "Unexpected state directory owner or permissions")
        # Only POSIX builtins here. Each external program gets its own explicit
        # QEMU invocation, since child execve cannot rely on host binfmt.
        self.execute("sh", "-ec", """
            test -z "$GATEWAY_URL"
            test "$MCP_HTTP_HOST" = 127.0.0.1
            test "$OH_MY_SAGE_STATE_DIR" = /var/lib/mijia-geek-mcp
            for tool in node nodejs npm npx; do
                if command -v "$tool" >/dev/null; then exit 1; fi
            done
        """)
        self.execute("sha256sum", "-c", f"{DOCS}/SHA256SUMS", workdir="/usr/local/bin")

    def verify_native(self):
        self.execute("sh", "-ec", """
            test "$(id -u):$(id -g)" = 1000:1000
            test "$(awk '/^Uid:/ {print $2}' /proc/1/status)" = 1000
            test "$(awk '/^Gid:/ {print $2}' /proc/1/status)" = 1000
            test -z "$GATEWAY_URL"
            test "$MCP_HTTP_HOST" = 127.0.0.1
            test "$(stat -c '%u:%g:%a' "$OH_MY_SAGE_STATE_DIR")" = 1000:1000:700
            for command in node nodejs npm npx; do
                if command -v "$command" >/dev/null; then exit 1; fi
            done
            cd /usr/local/bin || exit 1
            sha256sum -c /usr/share/doc/mijia-geek-mcp/SHA256SUMS
        """)

    def verify(self, version):
        if self.emulated_arm64:
            self.verify_emulation()
        else:
            self.verify_native()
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

    def seed_pending(self, pending):
        # Synthetic recovery evidence only. Never request a hub write to manufacture a receipt.
        if self.emulated_arm64:
            self.execute("mkdir", "-p", "-m", "700", f"{STATE}/pending")
            # Precreate exclusively with private permissions. tee reads the
            # Docker input pipe directly rather than reopening /dev/stdin.
            self.execute("sh", "-ec", """
                set -C
                umask 077
                : > "$OH_MY_SAGE_STATE_DIR/pending/pending-writes.json"
            """)
            require(self.execute("tee", f"{STATE}/{PENDING}", stdin=pending) == pending,
                    "Incomplete synthetic pending input")
        else:
            self.execute("sh", "-ec", """
                set -C
                umask 077
                cd "$OH_MY_SAGE_STATE_DIR" || exit 1
                mkdir -p pending
                cat > pending/pending-writes.json
            """, stdin=pending)

    def run(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
        pending = (ROOT / "tests/fixtures/hub/pending.json").read_bytes()
        require(len(json.loads(pending)) == 1, "Expected one synthetic pending operation")
        self.prepare_image()
        with self.fresh_volume():
            with self.instance():
                self.verify(version)
                digest = self.execute("sha256sum", BIN).decode().split()[0]
                draft = self.call("mijia_graph_draft_begin", name="Synthetic replacement")["draftId"]
                node = {"id": "start", "type": "onLoad", "cfg": {}, "inputs": {},
                        "outputs": {"output": []}, "props": {}}
                require(self.call("mijia_graph_draft_append", draftId=draft, nodes=[node])["appended"] == 1,
                        "Draft append failed")
                self.seed_pending(pending)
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
        for kind in ("container", "volume"):
            args = ("--all",) if kind == "container" else ()
            require(not self.docker(kind, "ls", *args, "--quiet", "--filter",
                                    f"label={self.label}").strip(),
                    f"Unexpected remaining rehearsal {kind}")
        mode = " (QEMU emulation on amd64, verified AArch64 ELF)" if self.emulated_arm64 else ""
        report = (f"Linux {self.arch}{mode}, version {version} — two healthy non-root containers, "
                  f"clean stops, disconnected MCP and persistent state verified.\n\n"
                  f"Image `{self.image}`  \nExecutable SHA-256 `{digest}`  \n"
                  f"Pending fixture SHA-256 `{hashlib.sha256(pending).hexdigest()}`\n")
        if self.prebuilt:
            print(report, end="")
        else:
            tag=f"mijia-geek-mcp:{version}-{self.arch}"
            self.docker("tag", self.image, tag)
            target=ROOT/"target"/"container"
            target.mkdir(exist_ok=True,parents=True)
            name=f"mijia-geek-mcp-{version}-docker-{self.arch}.tar.gz"
            import gzip
            with gzip.open(target/name,"wb",compresslevel=1) as f:
                f.write(self.docker("save",tag,timeout=240))
            sha=hashlib.sha256((target/name).read_bytes()).hexdigest()
            (target/(name+".sha256")).write_text(f"{sha}  {name}\n",encoding="ascii")
            with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
                summary.write(report)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--local-isolated", action="store_true")
    parser.add_argument("--arch", choices=("amd64", "arm64"))
    parser.add_argument("--image-id")
    parser.add_argument("--emulated-arm64", action="store_true",
                        help="Use the arm64 image's explicit QEMU interpreter on isolated amd64 Ubuntu")
    args = parser.parse_args()
    if args.local_isolated:
        parent = local_snapshot(args.arch, args.image_id, args.emulated_arm64)
        architecture = args.arch
    else:
        require(args.arch is None and args.image_id is None and not args.emulated_arm64,
                "Explicit architecture, image and emulation require --local-isolated")
        architecture = hosted_arch()
        parent = None
    with tempfile.TemporaryDirectory(prefix="mijia-native-", dir=parent) as directory:
        Rehearsal(Path(directory), architecture, args.image_id, args.emulated_arm64).run()


if __name__ == "__main__":
    main()
