//! Which model an inference server serves, read from its command line:
//! vLLM, SGLang, llama.cpp's `llama-server`, Text Generation Inference and
//! `mlx_lm.server`. Several of them on one machine otherwise all look alike
//! (`python`, or `VLLM::Worker`).
//!
//! Only the command line counts; nothing is asked of the servers. A model
//! chosen some other way (environment variables, a configuration file, in
//! Ollama's case its own store) stays unknown.

use std::collections::HashMap;

use crate::snapshot::ProcessInfo;

/// How a kind of server names its model and port on the command line.
struct Server {
    /// Options with the model, the most telling first.
    model: &'static [&'static str],
    /// Whether the model may also come right after the program (`vllm serve
    /// MODEL`).
    positional: bool,
    /// The port it takes unless told otherwise.
    default_port: u16,
}

const VLLM: Server = Server {
    model: &["--served-model-name", "--model"],
    positional: true,
    default_port: 8000,
};
const SGLANG: Server = Server {
    model: &["--served-model-name", "--model-path", "--model"],
    positional: false,
    default_port: 30000,
};
const LLAMA_SERVER: Server = Server {
    model: &["--alias", "-a", "--hf-repo", "-hf", "-hfr", "--model", "-m"],
    positional: false,
    default_port: 8080,
};
const TGI: Server = Server {
    model: &["--model-id"],
    positional: false,
    default_port: 3000,
};
const MLX: Server = Server {
    model: &["--model"],
    positional: false,
    default_port: 8080,
};

/// Titles the servers give the processes that do the work, which hold the
/// GPU's memory but not the options.
const WORKERS: [&str; 2] = ["VLLM::", "sglang::"];

/// What to show for the processes that serve a model, by pid: the model and
/// the port (`Qwen/Qwen3-8B :8000`). Workers get that of the server that
/// started them.
pub fn served_models(processes: &[ProcessInfo]) -> HashMap<u32, String> {
    let mut models: HashMap<u32, String> = processes
        .iter()
        .filter_map(|p| Some((p.pid, served_model(p)?)))
        .collect();
    if models.is_empty() {
        return models;
    }
    let parents: HashMap<u32, u32> = processes
        .iter()
        .filter_map(|p| Some((p.pid, p.parent_pid?)))
        .collect();
    for worker in processes.iter().filter(|p| is_worker(p)) {
        let mut pid = worker.pid;
        // Bounded in case of a loop in inconsistent data.
        for _ in 0..8 {
            if let Some(model) = models.get(&pid).cloned() {
                models.insert(worker.pid, model);
                break;
            }
            match parents.get(&pid) {
                Some(&parent) => pid = parent,
                None => break,
            }
        }
    }
    models
}

fn is_worker(process: &ProcessInfo) -> bool {
    WORKERS
        .iter()
        .any(|title| process.command.starts_with(title) || process.name.starts_with(title))
}

/// The model `process` itself was started to serve, with the port.
pub fn served_model(process: &ProcessInfo) -> Option<String> {
    let args: Vec<&str> = process.command.split_whitespace().collect();
    let (server, options) = recognize(&args)?;
    let model = server
        .model
        .iter()
        .find_map(|name| option(options, name))
        .or_else(|| {
            let first = *options.first()?;
            (server.positional && !first.starts_with('-')).then_some(first)
        })
        .and_then(short_name)?;
    let port = option(options, "--port")
        .and_then(|port| port.parse().ok())
        .unwrap_or(server.default_port);
    Some(format!("{model} :{port}"))
}

/// The kind of server a command line starts, and the arguments after what
/// tells so. The program itself must be the server (or Python running it):
/// an editor, a shell or `docker run` with one in its arguments is not.
fn recognize<'a, 'b>(args: &'b [&'a str]) -> Option<(&'static Server, &'b [&'a str])> {
    let mut at = 0;
    if program(args.first()?).starts_with("python") {
        // Past the interpreter's own options, up to `-m module` or a script.
        at = 1;
        while args.get(at)?.starts_with('-') && *args.get(at)? != "-m" {
            at += 1;
        }
        if args[at] == "-m" {
            at += 1;
        }
    }
    let next = args.get(at + 1).copied();
    let (server, used) = match program(args.get(at)?) {
        "vllm" if next == Some("serve") => (&VLLM, 2),
        "vllm.entrypoints.openai.api_server" | "vllm.entrypoints.api_server" => (&VLLM, 1),
        "sglang" if next == Some("serve") => (&SGLANG, 2),
        "sglang.launch_server" => (&SGLANG, 1),
        "llama-server" | "llama-server.exe" => (&LLAMA_SERVER, 1),
        "text-generation-launcher" => (&TGI, 1),
        "mlx_lm.server" => (&MLX, 1),
        "mlx_lm" if next == Some("server") => (&MLX, 2),
        _ => return None,
    };
    Some((server, &args[at + used..]))
}

/// A path's last part.
fn program(arg: &str) -> &str {
    arg.rsplit(['/', '\\']).next().unwrap_or(arg)
}

/// The value of an option, given as `--name value` or `--name=value`.
fn option<'a>(args: &[&'a str], name: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, arg)| {
        let rest = arg.strip_prefix(name)?;
        if rest.is_empty() {
            args.get(i + 1).copied().filter(|v| !v.starts_with('-'))
        } else {
            rest.strip_prefix('=').filter(|v| !v.is_empty())
        }
    })
}

/// A model's name without the folders it lies in. `None` for a file named
/// after its checksum (Ollama's), which tells nobody anything.
fn short_name(model: &str) -> Option<String> {
    let path = model.trim_end_matches(['/', '\\']);
    // Hugging Face's cache: .../models--Qwen--Qwen3-8B/snapshots/<commit>.
    if let Some(cached) = path
        .split(['/', '\\'])
        .find_map(|part| part.strip_prefix("models--"))
    {
        return Some(cached.replacen("--", "/", 1));
    }
    // `organization/model` is a name, anything deeper or rooted a path.
    let is_path = path.contains('\\')
        || path.starts_with(['/', '.', '~'])
        || path.matches('/').count() > 1
        || path.ends_with(".gguf");
    let name = if is_path { program(path) } else { path };
    let name = name.strip_suffix(".gguf").unwrap_or(name);
    (!name.is_empty() && !name.starts_with("sha256-")).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, command: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: Some(parent),
            command: command.to_owned(),
            ..Default::default()
        }
    }

    fn model(command: &str) -> Option<String> {
        served_model(&process(1, 0, command))
    }

    #[test]
    fn reads_the_model_and_port() {
        for (command, expected) in [
            (
                "/opt/venv/bin/python3 /opt/venv/bin/vllm serve Qwen/Qwen3-8B --port 8001",
                "Qwen/Qwen3-8B :8001",
            ),
            (
                "vllm serve /models/llama-70b/ --served-model-name chat big --port=9000",
                "chat :9000",
            ),
            (
                "python -u -m vllm.entrypoints.openai.api_server --model /models/llama-70b/",
                "llama-70b :8000",
            ),
            (
                "python3 -m sglang.launch_server --model-path Qwen/Qwen3-8B",
                "Qwen/Qwen3-8B :30000",
            ),
            (
                "./build/bin/llama-server -m /srv/models/gemma-3-27b-Q4_K_M.gguf -c 8192",
                "gemma-3-27b-Q4_K_M :8080",
            ),
            (
                "llama-server -hf ggml-org/gemma-3-4b-it-GGUF --port 8088",
                "ggml-org/gemma-3-4b-it-GGUF :8088",
            ),
            (
                r"C:\llama\llama-server.exe --model C:\models\qwen.gguf",
                "qwen :8080",
            ),
            (
                "text-generation-launcher --model-id \
                 /data/models--Qwen--Qwen3-8B/snapshots/abc123",
                "Qwen/Qwen3-8B :3000",
            ),
            (
                "python -m mlx_lm.server --model mlx-community/Qwen3-8B-4bit",
                "mlx-community/Qwen3-8B-4bit :8080",
            ),
        ] {
            assert_eq!(model(command).as_deref(), Some(expected), "{command}");
        }
    }

    #[test]
    fn leaves_other_processes_alone() {
        for command in [
            "",
            "python",
            "python -m",
            "python train.py --model vit",
            "zsh -c vllm serve Qwen/Qwen3-8B",
            "docker run vllm/vllm-openai --model Qwen/Qwen3-8B",
            "vim vllm",
            "vllm bench --model Qwen/Qwen3-8B",
            "vllm serve",
            "vllm serve --config server.yaml",
            // Started by Ollama.
            "/usr/local/lib/ollama/llama-server --model /models/blobs/sha256-bb7222 --port 46467",
        ] {
            assert_eq!(model(command), None, "{command}");
        }
    }

    #[test]
    fn workers_show_the_model_of_their_server() {
        let models = served_models(&[
            process(10, 1, "vllm serve Qwen/Qwen3-8B"),
            process(11, 10, "VLLM::EngineCore"),
            process(12, 11, "VLLM::Worker_TP0"),
            process(
                13,
                10,
                "python -c from multiprocessing.spawn import spawn_main",
            ),
            // Its server is gone; and a loop.
            process(20, 1, "VLLM::Worker_TP0"),
            process(30, 31, "VLLM::Worker_TP0"),
            process(31, 30, "VLLM::Worker_TP1"),
        ]);
        let mut pids: Vec<u32> = models.keys().copied().collect();
        pids.sort_unstable();
        assert_eq!(pids, [10, 11, 12]);
        assert_eq!(models[&12], "Qwen/Qwen3-8B :8000");
    }
}
