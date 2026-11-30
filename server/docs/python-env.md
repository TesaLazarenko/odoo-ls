# Python interpreter in a Docker container

Odoo often runs in a container, and its Python libraries are installed only there. The
server needs three things from the interpreter: its version, its `EXTENSION_SUFFIXES` and
the directories of its `sys.path` to resolve imports. It can take them from an interpreter
in a container without slowing down: the container is entered once per image (again at
the next start only if a copy failed), never per request.

## Configuration

```toml
[[config]]
name = "default"
odoo_path = "/home/me/src/odoo"            # or a directory of the container, see below
addons_paths = ["${workspaceFolder}/addons"]
python_command = "docker exec -i odoo python3"
# Optional: sys.path directories that are volumes, as container_path=host_path
path_mappings = ["/mnt/extra-addons=${workspaceFolder}/addons"]
```

- `python_command`: the interpreter as a command line, split like a shell would
  (quotes, backslash). It takes precedence over `python_path`. Any command that passes
  its arguments to the interpreter unchanged works (a wrapper script that ends with
  `exec python3 "$@"`…); `ssh host python3` does not, since ssh joins them into a remote
  shell line. `docker exec`, `docker container exec`, `docker compose exec <service>` and
  the same for `podman` (also `podman exec -l`), with global options (`--context`, `-H`) and a
  `sudo` prefix, get the container handling below.
- `path_mappings`: `container_path=host_path` entries. The host part is resolved like any
  path setting (`${workspaceFolder}`, relative to the config file) and must be a directory.
  A `sys.path` entry is mapped through the longest matching container prefix.

In CLI mode: `--python-command "docker exec -i odoo python3"` and
`--path-mapping /mnt/extra-addons=/home/me/addons` (repeatable).

**Odoo and addons in the container.** When `odoo_path` or an entry of `addons_paths` is not
a valid directory of this machine but an absolute path, and `python_command` enters a
container, it is taken as a directory of the container (also `-c`/`-a` in CLI mode):
- bind-mounted from a directory of this machine (`docker inspect`, `Mounts`): that directory is
  read, live, nothing is copied (`/mnt/extra-addons` of a compose file is usually this);
- in another mount (a named volume, a bind of another machine): copied at each start, since it
  can change any time;
- in the image: copied once per image to `<cache>/trees/<image id>/fs/<container path>`, and
  again when the container changed it (see below).

Of `odoo_path` only `odoo` and `addons` are copied, never the whole `dist-packages` an image may
keep Odoo in. Bytecode is left out; images, fonts, translations (`.po`, 748 of the 1.1 GB of
Odoo 18) and other files the server does not read become empty files, so that a file named in
a manifest or a data file still exists: Odoo 18 of `odoo-bot18:18.0` takes 227 MB.

## What happens at start

1. **One probe.** The interpreter runs one script that prints, as one JSON line, its
   version, `EXTENSION_SUFFIXES` and the `sys.path` directories; for a container also the
   names in each of them (a directory that cannot be listed is not an error, and names
   that are not UTF-8 are left out). A local interpreter is also run once (it used to be
   run twice).
2. **Container directories.** For a container command, the container is found first: the one
   named, or for `docker compose exec <service>` the container of the service
   (`docker compose [options] ps -a -q <service>`, the n-th with `--index n`), for
   `podman exec -l` the latest one (`podman ps -l -q`). Then each `sys.path` directory is
   - read at its host path when `path_mappings` covers it, or when the container bind-mounts it
     from a directory of this machine (`path_mappings` wins over the mount);
   - otherwise copied once per image to `<user cache dir>/odoo-ls/python-env/images/<image id>/fs/<container path>`.
     The copy runs `tar` in the container, without `__pycache__`, `*.pyc` and the `odoo`
     package (Odoo is read from `odoo_path`; in an official image it is 1.3 of the 1.4 GB
     of `dist-packages`). Compiled extensions become empty files: the server only checks
     that they exist. When `tar` fails in the container (the reason is logged), it falls
     back to `docker cp`, which streams everything and filters on this side. A copy is
     written to a temporary directory, marked complete and renamed; a directory without
     the mark (an interrupted copy, a copy of an older cache format) is copied again.
     Copies, the cache file and the removal of unused copies are done under a lock
     (`python-env/lock`), so two servers never remove or overwrite each other's copy. If
     a copy fails, the start goes on without that directory and the copy is retried at
     the next start.
3. **Cache.** The result is cached in `<user cache dir>/odoo-ls/python-env/envs/<hash of the
   command and mappings>.json` with the container's image ID, its bind mounts and what the
   container had changed in the copied directories (`docker diff`, listed before copying). On
   the next start the server runs `docker inspect` (it does not enter the container) and,
   while the image ID and the mounts are unchanged, uses the cache.
   **Changes of the running container** (`docker exec ... pip install`, an entrypoint that
   installs packages): `docker diff` does not enter the container either, but takes seconds
   (2.7 s for `odoo-bot18-odoo`), so the server does not wait for it: after the start it lists
   the changes in the background, once per container, and when the copied directories (or the
   copy of Odoo or addons) changed since they were copied, marks the copies out of date and asks
   the client to restart it (`$Odoo/restartNeeded`); the next start copies them again (to a new
   directory: `images/<image id>-<changes>`). Bytecode written at run time does not count. A run
   of `--parse`, which ends after its analysis, checks before using the copies instead.
   `docker diff` does not see into volumes: a copied `sys.path` directory in a named volume (a
   user site `~/.local` kept across containers, where `pip install --user` goes) has its names
   listed instead (`find` in the container, POSIX options only), when it is copied and in the
   same background check; installing, upgrading or removing a package changes them (its
   `*.dist-info`). When the image changes, the probe and the copy run again,
   and copies no cached environment refers to are removed. When Docker or the container
   is unavailable (`docker inspect` fails), or the image changed but the container cannot
   be entered (stopped, crashed), the last cached environment is used, with a note naming
   its image. Without any cache the interpreter is reported as unusable. The cache is
   ignored when it was written for another command or other mappings.

Only the start is concerned: afterwards the server reads the copies like any local
directory, and no request runs anything in the container.

## Measurements

Image `odoo-bot18:18.0` (Odoo 18, Python 3.12.3; `dist-packages` 1.5 GB of which `odoo`
1.3 GB), `--parse` of Odoo 18.0 community with one module that imports four libraries of
the image without a typeshed stub (`openupgradelib`, `cssselect`, `werkzeug`, the compiled
`markupsafe._speedups`) and one that does not exist. Times are the median of three runs.

| Interpreter | Time | Imports not found |
|---|---|---|
| `python3 -I -S` (control: no site-packages) | 0.91 s | all 5 |
| local `python3` (the host has the same libraries) | 1.35 s | 1 (the nonexistent one) |
| `docker exec`, first start (probe + `tar` copy, 87 MB) | 1.94 s | 1 |
| `docker exec`, next starts (`docker inspect` only) | 1.37 s | 1 |
| `docker exec`, container stopped (cache) | 1.37 s | 1 |
| `docker exec`, new image and container stopped (previous cache) | 1.35 s | 1 |

On a next start the only Docker call before the analysis is `docker inspect --type container
--format {{.Image}}\n{{json .Mounts}} <container>` (checked with strace); `docker diff` follows in
the background.

Odoo 18 of the image and the addons of the `odoo-bot18` project (`/mnt/extra-addons`, a bind
mount) given as container paths, `--parse` (which checks the copies before using them):

| Start | Time |
|---|---|
| first (probe, copies of `sys.path` and of Odoo, 227 MB) | 20.4 s |
| next (`docker inspect`, `docker diff` 2.7 s) | 6.5 s | With `docker cp` instead of `tar` in the
container (`tar` made to fail), the first start took 28 s for the same 87 MB copy: the
whole 1.5 GB is streamed and filtered on this side.

## Limits

- Recognized: `[sudo [options]] docker|podman [global options] exec|container exec|compose
  [compose options] exec [options] <container or service> <python>` and `podman exec -l`.
  Another form (a wrapper script, `docker run`) runs as a plain command, with a note in the
  log when it starts with `docker`/`podman`: nothing is copied or cached, the probe runs at
  each start, and only `sys.path` entries that exist here or are mapped are used. A compose
  service is looked up at each start (`ps`, it does not enter the container); when it has no
  container, the cached environment is used.
- A package installed in the running container is seen after one restart (see Cache): the
  start that notices it still uses the copies of before.
- The copies are keyed by the image and by what the container changed in them: containers
  of one image that changed nothing share them.
- A named volume on `sys.path` that is not listed in `path_mappings` is copied like the image's
  directories and checked by the names it holds (see Cache): a file changed in place without a
  new name is not noticed. Named volumes in `odoo_path`/`addons_paths` are copied at each start.
- A server still running on image X loses X's copies when another server with the same
  command and mappings starts on a new image Y (the copies of X are then unused). It
  keeps working with the files it has already read.
- Symbolic links of the container directories are not recreated in the copies (a link to
  a directory outside the copy would let a later entry write through it).
- Files that are not UTF-8 (a few old libraries, e.g. `xlwt`) are skipped, as they are
  for a local interpreter; so are file names that are not UTF-8 in the container
  directories.
- Timeouts: a call of the Docker CLI (`ps`, `inspect`, `ls`) is stopped after 60 s, the probe,
  `docker diff` and the listing of a volume after 180 s, a copy when its archive streams nothing
  for 300 s (a stalled `tar` is replaced by `docker cp`); the start then goes on as when the
  container is unavailable (the cache, or no interpreter).
