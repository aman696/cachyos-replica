//! Stand-ins for the model servers and their launchers, on free ports, for the tests of this folder.

use super::testutil::free_port;
use super::gate::find_listener_pid;
use super::models::{Model, Start};
use super::stop::stop_child;
use std::env;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

/// A new empty folder.
pub(super) fn temp_dir(tag: &str) -> PathBuf {
    let d = env::temp_dir().join(format!("kestrel-engine-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// A Strata run config with model files of its own in files/TAG.
pub(super) fn write_cfg(dir: &Path, file: &str, tag: &str) {
    let m = dir.join("files").join(tag);
    fs::create_dir_all(m.join("pack")).unwrap();
    fs::write(m.join("trunk.gguf"), "").unwrap();
    fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
    let m = m.display();
    let json = format!("{{\"model_name\": \"id-{tag}\", \"args\": [\"--pack\", \"{m}/pack\", \"--native\", \"{m}/trunk.gguf\", \"--kv\", \"int8\", \"--max-context\", \"32768\"]}}");
    fs::write(dir.join(file), json).unwrap();
}

fn write_run_configs(dir: &Path) {
    for m in [Model::default(), Model::abliterated_qwen()] {
        let rel = m.strata_cfg(Path::new("")).unwrap();
        write_cfg(dir, rel.to_str().unwrap(), if m.abliterated { "abliterated" } else { "normal" });
    }
}

/// A server that answers 200 to everything: arguments are the port (0: any) and a file for the port it got.
const SERVER: &str = "import http.server, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
    def log_message(self, *a):
        pass
s = http.server.HTTPServer(('127.0.0.1', int(sys.argv[1])), H)
open(sys.argv[2], 'w').write('%d\\n' % s.server_address[1])
s.serve_forever()
";

fn write_server(dir: &Path) {
    fs::create_dir_all(dir.join("serve")).unwrap();
    fs::write(dir.join("serve/server.py"), SERVER).unwrap();
}

pub(super) fn up(port: u16) -> bool {
    find_listener_pid(port).is_some()
}

pub(super) fn stop_fake(c: &mut Child) {
    stop_child(c, false, Duration::from_secs(20));
}

/// Strata's server with the normal model, in a process tree of its own. Returns the launcher and the port.
pub(super) fn fake_engine(dir: &Path, more: &str) -> (Child, u16) {
    write_server(dir);
    write_run_configs(dir);
    let _ = fs::remove_file(dir.join("port"));
    let cfg = Model::default().strata_cfg(dir).unwrap();
    let mut child = Command::new("bash")
        .args(["-c", &format!("trap 'kill $!; exit' TERM; python3 serve/server.py 0 port --offline --host 127.0.0.1 --config {} {} & wait", cfg.display(), more)])
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap_or_default())
        .current_dir(dir)
        .process_group(0)
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if let Some(p) = fs::read_to_string(dir.join("port")).ok().filter(|t| t.ends_with('\n')) {
            return (child, p.trim().parse().unwrap());
        }
        thread::sleep(Duration::from_millis(50));
    }
    stop_fake(&mut child);
    panic!("the stand-in did not start");
}

/// A folder with a stand-in for run-qwen4.sh, and a free port that its server uses. `starts` gets a line for each start.
/// A file `broken` in a model's folder makes its start fail, `slow` keeps it from getting ready.
pub(super) fn fake_qwen(name: &str) -> (PathBuf, u16) {
    let dir = temp_dir(name);
    write_server(&dir);
    write_run_configs(&dir);
    let port = free_port();
    let default = Model::default().strata_cfg(&dir).unwrap();
    let sh = format!(
        r#"if [ "$1" = --stop ]; then p=$(cat pid) && kill $p; while grep -q '^State:.[^Z]' /proc/$p/status 2>/dev/null; do sleep 0.05; done; exit; fi
echo $$ > pid; echo x >> starts
cfg={}; for a; do case $a in *.json) cfg=$a;; esac; done
m=$(dirname "$(grep -o '[^"]*trunk.gguf' "$cfg")")
[ -e "$m/broken" ] && exit 3
trap 'kill $!; wait; exit' TERM
if [ -e "$m/slow" ]; then sleep 60 & wait; fi
python3 serve/server.py {} port --offline --host 127.0.0.1 --native "$m/trunk.gguf" --pack "$m/pack" --max-context "${{2:-131072}}" "$@" & wait
"#,
        default.display(),
        port
    );
    fs::write(dir.join("run-qwen4.sh"), sh).unwrap();
    (dir, port)
}

/// A llama-server model with a script like run-mirothinker.sh. `more`: further arguments of its server.
pub(super) fn fake_llama(dir: &Path, name: &str, more: &str) -> Model {
    let file = dir.join(format!("{}.gguf", name));
    fs::write(&file, "").unwrap();
    let script = dir.join(format!("run-{}.sh", name));
    // The name of the program is argument 0.
    let sh = format!(
        "exec -a /x/llama-server python3 - -m {} -c \"$1\" --no-webui --no-webui-mcp-proxy --host 127.0.0.1 --port $PORT --alias {} {} <<EOF\nimport sys\nsys.argv = ['x', '$PORT', '{}/port']\n{}EOF\n",
        file.display(), name, more, dir.display(), SERVER
    );
    fs::write(&script, sh).unwrap();
    Model { name: name.into(), id: name.into(), start: Start::LlamaServer { script, file: Some(file) }, ctx: 16_384, ..Model::default() }
}
