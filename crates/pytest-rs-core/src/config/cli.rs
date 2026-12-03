use super::options::OptionParser;
use super::types::Config;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::ini::{ConfigResult, find_ini, load_config_from_path, semver_ge};
use super::types::{
    common_ancestor, dirs_from_args, is_negative_number, looks_like_path, shlex_split,
};
impl Config {
    // Core pytest options parsed into flags/values (queried via
    // get_flag/get_value); some are still inert and gain behavior as
    // features land.
    const CORE_FLAGS: [&str; 35] = [
        "fixtures",             // list available fixtures and exit (a la --collect-only)
        "fixtures-per-test",    // list fixtures used by each test and exit
        "loadscope-reorder",    // xdist: reorder loadscope work units by size (default on)
        "no-loadscope-reorder", // xdist: keep collection order for loadscope work units
        "force-short-summary",  // truncate short-summary messages even at -vv
        "no-fold-skipped",      // list each skipped test in the short summary
        "xfail-tb",             // show tracebacks for xfailed tests in XFAILURES
        "no-showlocals",        // overrides an addopts --showlocals / -l
        "markers",              // list registered markers (ini + plugin-registered) and exit
        "strict-config",
        "strict-markers",
        "strict",
        "collect-in-virtualenv",
        "cache-clear",
        "no-header",
        "no-summary",
        "disable-warnings", // no warnings summary (--disable-pytest-warnings)
        "continue-on-collection-errors",
        "exact-mode", // placeholder; harmless
        "doctest-modules",
        "doctest-continue-on-failure",
        "doctest-ignore-import-errors",
        "nbmake",                  // accepted-but-inert: notebook collection not implemented
        "worker",                  // hidden: this process is a -n worker (IPC on stdin/stdout)
        "runxfail",                // report xfail-marked tests as if unmarked
        "setup-only",              // run fixtures, skip the tests
        "setup-plan",              // show setup/teardown plan without executing fixtures
        "setup-show",              // run tests, narrating fixture setup/teardown
        "traceconfig",             // accepted-but-inert: plugin trace header not implemented
        "keep-duplicates",         // collect the same file once per duplicated arg
        "noconftest",              // do not load any conftest.py files
        "pdb",                     // start pdb on failures
        "trace",                   // break at start of each test
        "pyargs",                  // interpret args as python module paths
        "disable-plugin-autoload", // disable loading plugins from entry points
    ];
    const CORE_VALUES: [(&str, Option<char>); 46] = [
        ("confcutdir", None),
        ("deselect", None),
        ("log-level", None),
        ("log-format", None),
        ("log-date-format", None),
        ("log-cli-level", None),
        ("log-cli-format", None),
        ("log-cli-date-format", None),
        ("log-file", None),
        ("log-file-level", None),
        ("log-file-mode", None),
        ("log-file-format", None),
        ("log-file-date-format", None),
        ("log-disable", None),
        ("last-failed-no-failures", None),
        ("report-chars", Some('r')),
        ("markexpr", Some('m')),
        ("keyword", Some('k')),
        ("plugin", Some('p')),
        ("config-file", Some('c')),
        ("numprocesses", Some('n')),
        ("assert", None),
        ("tb", None),
        ("maxfail", None),
        ("max-warnings", None), // exit 6 when all pass but warnings exceed it
        ("durations", None),
        ("durations-min", None),
        ("color", None),
        ("code-highlight", None), // pygments source highlighting when colored: yes|no
        ("basetemp", None),
        ("import-mode", None),
        ("capture", None),
        ("show-capture", None), // which captured sections to show on failure
        ("doctest-glob", None),
        ("doctest-report", None),
        ("ignore", None),             // paths pruned from collection
        ("ignore-glob", None),        // fnmatch patterns pruned from collection
        ("junit-xml", None),          // JUnit XML report path (--junitxml alias)
        ("junit-prefix", None),       // classname prefix (--junitprefix alias)
        ("dist", None),               // accepted-but-inert: module-affinity load is the only mode
        ("maxprocesses", None),       // accepted-but-inert
        ("max-worker-restart", None), // accepted-but-inert: workers are not restarted
        ("tx", None),                 // xdist gateway specs ("2*popen", "popen//chdir=DIR")
        ("rsyncdir", None),           // accepted-but-inert: fork workers share the filesystem
        ("pdbcls", None),             // custom debugger class (modname:classname)
        ("pastebin", None),           // "failed"|"all": post session/failure info to bpaste.net
    ];

    /// Whether `arg` is one of pytest's own options that takes a value as
    /// the next argument (`--basetemp DIR`, `-k EXPR`, ...). The bundled
    /// xdist options are plugin options upstream, unknown when the rootdir
    /// is determined, so they are left out.
    fn core_option_takes_value(arg: &str) -> bool {
        const XDIST: [&str; 6] = [
            "numprocesses",
            "dist",
            "maxprocesses",
            "max-worker-restart",
            "tx",
            "rsyncdir",
        ];
        if let Some(long) = arg.strip_prefix("--") {
            return !long.contains('=')
                && (matches!(
                    long,
                    "junitxml"
                        | "junitprefix"
                        | "lfnf"
                        | "rootdir"
                        | "override-ini"
                        | "pythonwarnings"
                ) || Self::CORE_VALUES
                    .iter()
                    .any(|(name, _)| *name == long && !XDIST.contains(name)));
        }
        let mut chars = arg.chars().skip(1);
        match (chars.next(), chars.next()) {
            (Some(short), None) => {
                matches!(short, 'o' | 'W')
                    || Self::CORE_VALUES
                        .iter()
                        .any(|(name, s)| *s == Some(short) && !XDIST.contains(name))
            }
            _ => false,
        }
    }

    /// Bundled-plugin names blocked via `-p no:X`/`--plugin no:X`/`-pno:X`,
    /// scanned from the raw argv (after addopts splicing, before clap parses
    /// it). A blocked plugin's own CLI options must not be registered at
    /// all, or clap accepts them instead of upstream's
    /// "unrecognized arguments" UsageError (e.g. `-p no:capture -s`: `-s`
    /// belongs to the now-disabled capture plugin). Also raises upstream's
    /// UsageError for `-p no:X` naming a conftest.py file — conftest files
    /// aren't plugins and can't be disabled this way (`--noconftest` is the
    /// real switch); upstream's `consider_pluginarg` checks this before
    /// anything else about the `-p` value.
    fn blocked_bundled_plugins(argv: &[String]) -> Result<HashSet<String>, String> {
        let mut blocked = HashSet::new();
        for (i, arg) in argv.iter().enumerate() {
            // Upstream's own pre-parse scan (Config._preparse) strips the
            // value before checking — `-p " no:capture"`-style whitespace
            // (e.g. from a single "-p no:capture" argv token) still counts.
            let value = if let Some(rest) = arg.strip_prefix("--plugin=") {
                Some(rest.trim().to_string())
            } else if arg == "-p" || arg == "--plugin" {
                argv.get(i + 1).map(|v| v.trim().to_string())
            } else {
                arg.strip_prefix("-p").map(|v| v.trim().to_string())
            };
            if let Some(name) = value.as_deref().and_then(|v| v.strip_prefix("no:")) {
                if name.ends_with("conftest.py") {
                    return Err(format!(
                        "Blocking conftest files using -p is not supported: -p no:{name}\n\
                         conftest.py files are not plugins and cannot be disabled via -p.\n"
                    ));
                }
                blocked.insert(name.to_string());
            }
        }
        Ok(blocked)
    }

    fn xdist_only(name: &str) -> bool {
        matches!(
            name,
            "numprocesses"
                | "dist"
                | "maxprocesses"
                | "worker"
                | "tx"
                | "rsyncdir"
                | "loadscope-reorder"
                | "no-loadscope-reorder"
        )
    }

    /// Assemble the clap parser: core pytest flags/values, cacheprovider
    /// and -n/xdist options (when built in), plus plugin pytest_addoption
    /// specs. Depends only on the parser's registered option specs.
    fn build_clap_command(parser: &OptionParser, blocked: &HashSet<String>) -> clap::Command {
        let mut cmd = clap::Command::new("pytest-rs")
            .override_usage(Self::usage_line())
            // A plain flag, not clap's own auto --help: showing help needs
            // conftest/plugin option registration first (a malformed plugin
            // option must still show a reduced "minimal help", matching
            // upstream) — see Config::help_text.
            .disable_help_flag(true)
            .disable_version_flag(true)
            .arg(
                clap::Arg::new("help")
                    .short('h')
                    .long("help")
                    .action(clap::ArgAction::SetTrue)
                    .help("Show help message and configuration info"),
            )
            .arg(
                clap::Arg::new("version")
                    .short('V')
                    .long("version")
                    .action(clap::ArgAction::Count)
                    .help(
                        "Display pytest version and information about plugins.\n\
                         When given twice, also display information about\nplugins.",
                    ),
            )
            .arg(
                clap::Arg::new("paths")
                    .num_args(0..)
                    .value_name("FILE_OR_DIR"),
            )
            .arg(
                clap::Arg::new("verbose")
                    .short('v')
                    .long("verbose")
                    .action(clap::ArgAction::Count),
            )
            .arg(
                clap::Arg::new("quiet")
                    .short('q')
                    .long("quiet")
                    .action(clap::ArgAction::Count),
            )
            .arg(
                // pytest's --verbosity=N sets the global verbose level
                // directly (may be negative, so allow a leading hyphen).
                clap::Arg::new("verbosity")
                    .long("verbosity")
                    .value_name("VERBOSE")
                    .allow_hyphen_values(true)
                    .num_args(1),
            )
            .arg(
                clap::Arg::new("exitfirst")
                    .short('x')
                    .long("exitfirst")
                    .action(clap::ArgAction::SetTrue),
            )
            .arg(
                clap::Arg::new("collect-only")
                    .long("collect-only")
                    .aliases(["co", "collectonly"])
                    .action(clap::ArgAction::SetTrue),
            )
            .arg(
                clap::Arg::new("override-ini")
                    .short('o')
                    .long("override-ini")
                    .value_name("NAME=VALUE")
                    .action(clap::ArgAction::Append),
            )
            .arg(
                clap::Arg::new("pythonwarnings")
                    .short('W')
                    .long("pythonwarnings")
                    .value_name("WARNING")
                    .action(clap::ArgAction::Append),
            );
        let has_xdist = cfg!(feature = "xdist");
        for flag in Self::CORE_FLAGS {
            if !has_xdist && Self::xdist_only(flag) {
                continue;
            }
            let mut arg = clap::Arg::new(flag)
                .long(flag)
                .action(clap::ArgAction::SetTrue)
                .hide(true);
            // Upstream's other spellings of the same options:
            // --funcargs is its deprecated alias for --fixtures.
            let alias = match flag {
                "fixtures" => Some("funcargs"),
                "disable-warnings" => Some("disable-pytest-warnings"),
                "setup-only" => Some("setuponly"),
                "setup-plan" => Some("setupplan"),
                "setup-show" => Some("setupshow"),
                "keep-duplicates" => Some("keepduplicates"),
                "traceconfig" => Some("trace-config"),
                _ => None,
            };
            if let Some(alias) = alias {
                arg = arg.alias(alias);
            }
            cmd = cmd.arg(arg);
        }
        if has_xdist {
            // xdist's `-d`: distribute with the default load scheduler.
            cmd = cmd.arg(
                clap::Arg::new("dist-load")
                    .short('d')
                    .action(clap::ArgAction::SetTrue)
                    .hide(true),
            );
            // xdist's `-f`/`--looponfail`: rerun on file changes.
            cmd = cmd.arg(
                clap::Arg::new("looponfail")
                    .short('f')
                    .long("looponfail")
                    .action(clap::ArgAction::SetTrue)
                    .hide(true),
            );
        }
        if !blocked.contains("capture") {
            cmd = cmd.arg(
                clap::Arg::new("capture-disable")
                    .short('s')
                    .action(clap::ArgAction::SetTrue)
                    .hide(true),
            );
        }
        // -l / --showlocals: show local variables in tracebacks.
        cmd = cmd.arg(
            clap::Arg::new("showlocals")
                .short('l')
                .long("showlocals")
                .action(clap::ArgAction::SetTrue)
                .hide(true),
        );
        // --fulltrace/--full-trace: don't cut any tracebacks (read as the
        // `fulltrace` option by the config proxy). pytest accepts both
        // spellings, and its KeyboardInterrupt banner names --full-trace.
        cmd = cmd.arg(
            clap::Arg::new("full-trace")
                .long("fulltrace")
                .alias("full-trace")
                .action(clap::ArgAction::SetTrue)
                .hide(true),
        );
        // cacheprovider selection flags (each with its long-form alias).
        for (name, alias) in [
            ("lf", "last-failed"),
            ("ff", "failed-first"),
            ("nf", "new-first"),
            ("sw", "stepwise"),
            ("sw-reset", "stepwise-reset"),
        ] {
            cmd = cmd.arg(
                clap::Arg::new(name)
                    .long(name)
                    .alias(alias)
                    .action(clap::ArgAction::SetTrue)
                    .hide(true),
            );
        }
        cmd = cmd.arg(
            clap::Arg::new("sw-skip")
                .long("sw-skip")
                .alias("stepwise-skip")
                .action(clap::ArgAction::SetTrue)
                .help("Ignore the first failing test but stop on the next failing test. Implicitly enables --stepwise."),
        );
        cmd = cmd.arg(
            clap::Arg::new("cache-show")
                .long("cache-show")
                .value_name("GLOB")
                .num_args(0..=1)
                .default_missing_value("*")
                .action(clap::ArgAction::Append)
                .hide(true),
        );
        cmd = cmd.arg(
            clap::Arg::new("debug")
                .long("debug")
                .value_name("DEBUG_FILE_NAME")
                .num_args(0..=1)
                .default_missing_value("pytestdebug.log")
                .action(clap::ArgAction::Append)
                .help("Store internal tracing debug information in this log\nfile. This file is opened with 'w' and truncated as a\nresult.\nDefault: pytestdebug.log."),
        );
        for (name, short) in Self::CORE_VALUES.into_iter().chain([("rootdir-opt", None)]) {
            if !has_xdist && Self::xdist_only(name) {
                continue;
            }
            if name == "capture" && blocked.contains("capture") {
                continue;
            }
            let mut arg = clap::Arg::new(name)
                .value_name("VALUE")
                .action(clap::ArgAction::Append)
                .hide(true);
            arg = match name {
                "rootdir-opt" => arg.long("rootdir"),
                "last-failed-no-failures" => arg.long(name).alias("lfnf"),
                "junit-xml" => arg.long(name).alias("junitxml"),
                "junit-prefix" => arg.long(name).alias("junitprefix"),
                _ => arg.long(name),
            };
            if let Some(short) = short {
                arg = arg.short(short);
            }
            cmd = cmd.arg(arg);
        }

        for opt in &parser.opts {
            let arg = clap::Arg::new(opt.name.clone())
                .long(opt.name.clone())
                .help(opt.help.clone());
            let arg = if opt.takes_value {
                let arg = arg.action(clap::ArgAction::Append);
                let arg = if opt.optional_value {
                    arg.num_args(0..=1).default_missing_value("")
                } else {
                    arg
                };
                let arg = if opt.require_equals {
                    arg.require_equals(true)
                } else {
                    arg
                };
                match &opt.default {
                    Some(d) => arg.default_value(d.clone()),
                    None => arg,
                }
            } else {
                arg.action(clap::ArgAction::SetTrue)
            };
            cmd = cmd.arg(arg);
        }
        cmd
    }

    /// Read the parsed clap matches into the core flag set, value map, and
    /// plugin option list (-p NAME), honoring the xdist build gate.
    fn extract_match_flags_values(
        matches: &clap::ArgMatches,
        parser: &OptionParser,
        blocked: &HashSet<String>,
    ) -> (HashSet<String>, HashMap<String, String>, Vec<String>) {
        let has_xdist = cfg!(feature = "xdist");
        let mut flags = HashSet::new();
        let mut values = HashMap::new();
        for opt in &parser.opts {
            if opt.takes_value {
                if let Some(parsed) = matches.get_many::<String>(&opt.name) {
                    let parsed: Vec<&str> = parsed.map(String::as_str).collect();
                    let stored = if opt.optional_value {
                        // Append semantics: occurrences newline-joined
                        // (split back via get_values).
                        parsed.join("\n")
                    } else {
                        // argparse semantics: the last occurrence wins.
                        (*parsed.last().expect("get_many is non-empty")).to_string()
                    };
                    values.insert(opt.name.clone(), stored);
                }
            } else if matches.get_flag(&opt.name) {
                flags.insert(opt.name.clone());
            }
        }
        for flag in Self::CORE_FLAGS.into_iter().chain([
            "capture-disable",
            "showlocals",
            "full-trace",
            "lf",
            "ff",
            "nf",
            "sw",
            "sw-skip",
            "sw-reset",
        ]) {
            if !has_xdist && Self::xdist_only(flag) {
                continue;
            }
            if flag == "capture-disable" && blocked.contains("capture") {
                continue;
            }
            if matches.get_flag(flag) {
                flags.insert(flag.to_string());
            }
        }
        if has_xdist && matches.get_flag("dist-load") {
            flags.insert("dist-load".to_string());
        }
        if has_xdist && matches.get_flag("looponfail") {
            flags.insert("looponfail".to_string());
        }
        if let Some(mut parsed) = matches.get_many::<String>("cache-show")
            && let Some(last) = parsed.next_back()
        {
            values.insert("cache-show".to_string(), last.clone());
        }
        if let Some(mut parsed) = matches.get_many::<String>("debug")
            && let Some(last) = parsed.next_back()
        {
            values.insert("debug".to_string(), last.clone());
        }
        let mut plugin_opts = Vec::new();
        for (name, _) in Self::CORE_VALUES {
            if !has_xdist && Self::xdist_only(name) {
                continue;
            }
            if name == "capture" && blocked.contains("capture") {
                continue;
            }
            let Some(parsed) = matches.get_many::<String>(name) else {
                continue;
            };
            let parsed: Vec<&String> = parsed.collect();
            if name == "plugin" {
                plugin_opts = parsed.iter().map(|v| v.trim().to_string()).collect();
            }
            if matches!(
                name,
                "deselect"
                    | "doctest-glob"
                    | "log-disable"
                    | "tx"
                    | "rsyncdir"
                    | "ignore"
                    | "ignore-glob"
            ) {
                // Every occurrence matters (newline-joined for get_values).
                let joined = parsed
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                values.insert(name.to_string(), joined);
            } else if let Some(last) = parsed.last() {
                values.insert(name.to_string(), (*last).clone());
            }
        }
        (flags, values, plugin_opts)
    }

    /// Locate the pytest config file (explicit -c, else auto-discovery) and
    /// the rootdir, validating --rootdir. Returns
    /// (rootdir, config file name, parsed ini map, ignored config files).
    fn resolve_config_and_rootdir(argv: &[String], cwd: &Path) -> Result<ConfigResult, String> {
        let cwd = cwd.to_path_buf();
        // Pre-scan argv for -c/--config-file; when present, use the explicit
        // path directly instead of auto-discovery (pytest's inifile= path).
        let explicit_config: Option<String> = {
            let mut found = None;
            let mut i = 1;
            while i < argv.len() {
                let arg = &argv[i];
                if (arg == "-c" || arg == "--config-file") && i + 1 < argv.len() {
                    found = Some(argv[i + 1].clone());
                    break;
                } else if let Some(rest) = arg.strip_prefix("--config-file=") {
                    found = Some(rest.to_string());
                    break;
                }
                i += 1;
            }
            found
        };

        // Config-file search starts at the common ancestor of cwd and the
        // path-like args (pytest's rootdir algorithm); with no config file
        // anywhere, the ancestor itself is the rootdir.
        let (rootdir, config_file_name, ini_file, ignored_config_files, toml_types) =
            if let Some(cf_arg) = explicit_config {
                let cf_path = if Path::new(&cf_arg).is_absolute() {
                    PathBuf::from(&cf_arg)
                } else {
                    cwd.join(&cf_arg)
                };
                // Upstream resolves inipath via os.path.abspath (normalizes
                // ".." segments without following symlinks); canonicalize is
                // the closest std equivalent and the file must already exist
                // to be loaded as an ini anyway.
                // pytest 9.2 (#14716): a missing path, a directory or an
                // unsupported format is a UsageError.
                if !cf_path.exists() {
                    return Err(format!(
                        "Config file '{}' not found. Check your '-c/--config-file' option.",
                        cf_path.display()
                    ));
                }
                if cf_path.is_dir() {
                    return Err(format!(
                        "Config file '{}' is a directory. Check your '-c/--config-file' option.",
                        cf_path.display()
                    ));
                }
                let cf_path = std::fs::canonicalize(&cf_path).unwrap_or(cf_path);
                let has_loader = matches!(
                    cf_path.file_name().and_then(|n| n.to_str()),
                    Some(
                        "pytest.toml"
                            | ".pytest.toml"
                            | "pytest.ini"
                            | ".pytest.ini"
                            | "pyproject.toml"
                            | "tox.ini"
                            | "setup.cfg"
                    )
                ) || matches!(
                    cf_path.extension().and_then(|e| e.to_str()),
                    Some("ini" | "cfg" | "toml")
                );
                if !has_loader && cf_path.is_file() {
                    return Err(format!(
                        "Config file '{}' has an unsupported format. \
                         Supported extensions are: .cfg, .ini, .toml.",
                        cf_path.display()
                    ));
                }
                if cf_path.is_file() {
                    let (ini_file, toml_types) = load_config_from_path(&cf_path)?;
                    let rootdir = cf_path
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| cwd.clone());
                    let file_name = cf_path.file_name().map(|n| n.to_string_lossy().to_string());
                    (rootdir, file_name, ini_file, Vec::new(), toml_types)
                } else {
                    // Not a regular file (--config-file=/dev/null): no
                    // configuration, and the rootdir is not derived from it
                    // (#11502).
                    let ancestor = common_ancestor(&dirs_from_args(
                        cwd.as_ref(),
                        argv,
                        Self::core_option_takes_value,
                    ));
                    let mut rootdir = common_ancestor(&[cwd.clone(), ancestor]);
                    if rootdir.parent().is_none() {
                        rootdir = cwd.clone();
                    }
                    (
                        rootdir,
                        Some(cf_path.to_string_lossy().to_string()),
                        HashMap::new(),
                        Vec::new(),
                        HashMap::new(),
                    )
                }
            } else {
                let dirs = dirs_from_args(cwd.as_ref(), argv, Self::core_option_takes_value);
                let ancestor = common_ancestor(&dirs);
                let found = find_ini(&ancestor)?;
                if found.1.is_some() {
                    found
                } else {
                    // No config file above the args' common ancestor: pytest's
                    // determine_setup then tries, unless --rootdir is given,
                    // a setup.py in the ancestor's chain, then each arg's own
                    // chain (a plugin option's value, e.g. `--durations-path
                    // /elsewhere/d.json`, is an arg too and can pull the
                    // ancestor out of the project); otherwise the common
                    // ancestor of the invocation dir and the args' ancestor,
                    // so `pytest a a/b` from the parent roots at the
                    // invocation dir — unless that is the filesystem root.
                    let rootdir_given = argv
                        .iter()
                        .any(|arg| arg == "--rootdir" || arg.starts_with("--rootdir="));
                    let setup_py = (!rootdir_given)
                        .then(|| {
                            ancestor
                                .ancestors()
                                .find(|dir| dir.join("setup.py").is_file())
                                .map(Path::to_path_buf)
                        })
                        .flatten();
                    let per_arg =
                        if rootdir_given || setup_py.is_some() || dirs == [ancestor.clone()] {
                            None
                        } else {
                            dirs.iter()
                                .map(|dir| find_ini(dir))
                                .find(|found| found.as_ref().map_or(true, |f| f.1.is_some()))
                                .transpose()?
                        };
                    match (setup_py, per_arg) {
                        (Some(dir), _) => (dir, None, found.2, found.3, HashMap::new()),
                        (None, Some(per_arg)) => per_arg,
                        (None, None) => {
                            let mut rootdir = common_ancestor(&[cwd.clone(), ancestor.clone()]);
                            if rootdir.parent().is_none() {
                                rootdir = ancestor;
                            }
                            (rootdir, None, found.2, found.3, HashMap::new())
                        }
                    }
                }
            };

        // --rootdir=DIR must point at an existing directory (upstream
        // determine_setup raises a UsageError otherwise).
        let rootdir_arg = {
            let mut value = None;
            let mut iter = argv.iter();
            while let Some(arg) = iter.next() {
                if let Some(rest) = arg.strip_prefix("--rootdir=") {
                    value = Some(rest.to_string());
                } else if arg == "--rootdir" {
                    value = iter.next().cloned();
                }
            }
            value
        };
        let rootdir = if let Some(arg) = rootdir_arg {
            // Expand $ENV_VAR references (pytest uses os.path.expandvars).
            let expanded = {
                let s = arg.clone();
                // Walk through and replace $VAR or ${VAR} tokens.
                let mut out = String::with_capacity(s.len());
                let bytes = s.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'$' {
                        i += 1;
                        let braced = i < bytes.len() && bytes[i] == b'{';
                        if braced {
                            i += 1;
                        }
                        let start = i;
                        while i < bytes.len()
                            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                        {
                            i += 1;
                        }
                        if braced && i < bytes.len() && bytes[i] == b'}' {
                            i += 1;
                        }
                        let name = &s[start..i - if braced { 1 } else { 0 }];
                        if let Ok(val) = std::env::var(name) {
                            out.push_str(&val);
                        }
                    } else {
                        out.push(bytes[i] as char);
                        i += 1;
                    }
                }
                out
            };
            let path = if Path::new(&expanded).is_absolute() {
                PathBuf::from(&expanded)
            } else {
                cwd.join(&expanded)
            };
            if !path.is_dir() {
                return Err(format!(
                    "Directory '{}' not found. Check your '--rootdir' option.",
                    path.display()
                ));
            }
            // Canonicalize to resolve symlinks (macOS /var → /private/var).
            path.canonicalize().unwrap_or(path)
        } else {
            rootdir
        };
        Ok((
            rootdir,
            config_file_name,
            ini_file,
            ignored_config_files,
            toml_types,
        ))
    }

    /// Rootdir-only re-derivation for a forked xdist worker that just
    /// `chdir`'d (see `dist.rs`'s fork child branch): a spawned worker gets
    /// this "for free" by re-running the whole config pipeline fresh from
    /// the new cwd, but a forked child inherits an already-parsed `Config`
    /// whose `ini`/addopts/etc. were correctly derived once, pre-fork, and
    /// must not be re-derived or re-applied — only `rootdir` (which
    /// `file_nodeid` computes paths relative to) needs to catch up with the
    /// new cwd. Delegates to `resolve_config_and_rootdir` so this can never
    /// drift from what the spawned sibling would compute, and discards
    /// everything but the rootdir it returns.
    pub(crate) fn recompute_rootdir(argv: &[String], cwd: &Path) -> Option<PathBuf> {
        Self::resolve_config_and_rootdir(argv, cwd)
            .ok()
            .map(|t| t.0)
    }

    /// Split argv into the args clap parses (`kept`) and the long flags it
    /// doesn't know, deferred for python-plugin pytest_addoption specs.
    fn partition_plugin_args(argv: Vec<String>, cmd: &clap::Command) -> (Vec<String>, Vec<String>) {
        // Long flags clap doesn't know are deferred for python-plugin
        // option specs (pytest_addoption runs after the interpreter is up).
        // Only the self-contained `--flag` / `--flag=value` forms are
        // recognized; unregistered leftovers usage-error at configure.
        let mut known_longs: HashSet<String> = cmd
            .get_arguments()
            .flat_map(|arg| {
                arg.get_long().into_iter().map(str::to_string).chain(
                    arg.get_all_aliases()
                        .into_iter()
                        .flatten()
                        .map(str::to_string),
                )
            })
            .collect();
        // clap's auto-generated --help and --version don't appear in
        // get_arguments(), so add them explicitly so they are never
        // deferred to plugin_args (where they would cause a USAGE_ERROR).
        known_longs.insert("help".to_string());
        known_longs.insert("version".to_string());
        let mut plugin_args = Vec::new();
        let mut kept = Vec::new();
        let mut tokens = argv.into_iter().enumerate().peekable();
        while let Some((idx, token)) = tokens.next() {
            if idx == 0 || !token.starts_with("--") || token == "--" {
                kept.push(token);
                continue;
            }
            let name = token[2..].split('=').next().unwrap_or("");
            if known_longs.contains(name) {
                kept.push(token);
                continue;
            }
            // A separate value token (`--flag value`) is deferred with the
            // flag; whether the spec consumes it is decided at apply time.
            let space_value = !token.contains('=');
            plugin_args.push(token);
            if space_value {
                // Always consume the first non-flag token: most plugin
                // options take exactly one value, and that value may be a
                // path (e.g. `--metadata-from-json-file /path/to/f.json`).
                if let Some((_, next)) = tokens.peek()
                    && (!next.starts_with('-') || is_negative_number(next))
                {
                    plugin_args.push(tokens.next().expect("peeked").1);
                }
                // Continue consuming non-flag, non-path tokens for nargs>1
                // options (e.g. `--metadata key value`).
                while let Some((_, next)) = tokens.peek() {
                    if (next.starts_with('-') && !is_negative_number(next)) || looks_like_path(next)
                    {
                        break;
                    }
                    plugin_args.push(tokens.next().expect("peeked").1);
                }
            }
        }
        (kept, plugin_args)
    }

    /// clap's one-line usage synopsis (name + `[OPTIONS] [FILE_OR_DIR]...`),
    /// fixed regardless of which plugins registered options — the paths
    /// positional and `[OPTIONS]` collapse are static in `build_clap_command`.
    /// Upstream's `PytestArgumentParser.error()` always prefixes UsageError
    /// messages with this same synopsis (`self.format_usage() + msg`); reused
    /// wherever a Rust-raised UsageError needs the same treatment.
    pub(crate) fn usage_synopsis() -> String {
        format!("usage: {}\n", Self::usage_line())
    }

    /// The program name in usage and error messages (pytest 9.2, #1764):
    /// "pytest", "python -m pytest" or "pytest.main()", as the Python entry
    /// points (pytest.main / console_main, pytester) pass it in
    /// PYTEST_RS_PROG.
    pub(crate) fn prog_name() -> String {
        std::env::var("PYTEST_RS_PROG")
            .ok()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "pytest".to_string())
    }

    fn usage_line() -> String {
        format!(
            "{} [options] [file_or_dir] [file_or_dir] [...]",
            Self::prog_name()
        )
    }

    /// Rewrite clap's auto-generated `--help` text into upstream's
    /// argparse-based `showhelp()`/`print_help()` shape: only the section
    /// headings clap and argparse disagree on. This is also exactly what
    /// upstream prints for its "minimal help" (a UsageError from a plugin's
    /// own option parsing, e.g. a missing required value) — the ini-options
    /// listing, "Environment variables:" section, and markers/fixtures
    /// footer (see `HELP_FOOTER`) are additions `showhelp()` makes only on
    /// the full-help path and need a fully configured session (conftest/
    /// plugin ini keys aren't known yet at this point in argument parsing),
    /// so they aren't reproduced here either way.
    fn to_argparse_style_help(clap_help: &str) -> String {
        let mut out = String::new();
        for line in clap_help.lines() {
            match line {
                "Arguments:" => out.push_str("positional arguments:\n"),
                "Options:" => out.push_str("options:\n"),
                _ => {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        out
    }

    /// The full-help-only footer (upstream's `showhelp()`, after the option
    /// listing) — printed when `--help` reaches it with no UsageError.
    pub(crate) const HELP_FOOTER: &str = "\n\
        to see available markers type: pytest --markers\n\
        to see available fixtures type: pytest --fixtures\n\
        (shown according to specified file_or_dir or current dir if not specified; \
        fixtures with leading '_' are only shown with the '-v' option\n";

    pub fn from_args(parser: OptionParser, argv: Vec<String>) -> Result<Self, String> {
        // `argv[0]` is always a program-name placeholder regardless of caller
        // (the real CLI's actual argv[0], or a synthetic "pytest-rs" from
        // in-process callers) — the rest is exactly what was passed to
        // `pytest.main()`/the CLI, for `config.invocation_params.args`.
        let invocation_args = argv.get(1..).map(<[String]>::to_vec).unwrap_or_default();
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        let (rootdir, config_file_name, ini_file, ignored_config_files, toml_types) =
            Self::resolve_config_and_rootdir(&argv, &cwd)?;

        // addopts from the config file are prepended to the CLI args.
        // `-o addopts=...` wins over the file: it must apply here, before
        // clap parsing, or the override could never disable addopts.
        let mut argv = argv;
        // A spawned xdist worker (spawn mode) receives the controller's
        // `effective_args`, which already include the ini addopts and
        // PYTEST_ADDOPTS expansion (PYTEST_ADDOPTS is unset on the worker so
        // the env splice below is a no-op). Re-applying the ini addopts here
        // would duplicate them and make clap reject repeated boolean flags
        // such as `--strict-markers`. Forked workers never re-enter from_args
        // (they inherit the parsed config), so `--worker` uniquely identifies
        // a spawned worker process.
        let spawned_worker = argv.iter().any(|a| a == "--worker");
        let mut override_addopts: Option<String> = None;
        let mut idx = 1;
        while idx < argv.len() {
            let arg = &argv[idx];
            let entry: Option<&str> = if arg == "-o" || arg == "--override-ini" {
                idx += 1;
                argv.get(idx).map(String::as_str)
            } else if let Some(rest) = arg.strip_prefix("--override-ini=") {
                Some(rest)
            } else if let Some(rest) = arg.strip_prefix("-o") {
                (!rest.is_empty()).then_some(rest)
            } else {
                None
            };
            if let Some(value) = entry.and_then(|entry| entry.strip_prefix("addopts=")) {
                override_addopts = Some(value.to_string());
            }
            idx += 1;
        }
        // PYTEST_ADDOPTS env args sit between ini addopts and the CLI
        // (upstream: ini addopts, then env, then command line).
        if let Ok(env_addopts) = std::env::var("PYTEST_ADDOPTS")
            && !env_addopts.trim().is_empty()
        {
            argv.splice(1..1, shlex_split(&env_addopts));
        }
        let addopts = override_addopts.or_else(|| ini_file.get("addopts").cloned());
        if !spawned_worker && let Some(addopts) = addopts {
            // A TOML-array addopts is stored NUL-joined (see parse_toml_pytest);
            // each element is already one literal argument, so split on the
            // sentinel rather than shlex-splitting (which would re-split an
            // element like "not performance"). A plain string addopts has no
            // NUL and shlex-splits: `-m "not performance"` stays one argument.
            let args: Vec<String> = if addopts.contains('\x00') {
                addopts.split('\x00').map(str::to_string).collect()
            } else {
                shlex_split(&addopts)
            };
            // Validate addopts in isolation (upstream parity): -o/-override-ini
            // must have a following value within the addopts args themselves.
            if let Some(msg) = Self::check_addopts_override_ini(&args) {
                return Err(format!(
                    "pytest: {msg}\n  config source: via addopts config"
                ));
            }
            argv.splice(1..1, args);
        }

        // Handle --version/-V before clap so we control the output format.
        // Count occurrences: single = short version, 2+ = verbose with path.
        // A `-VV` cluster counts each V, like argparse's count action.
        let version_count: usize = argv
            .iter()
            .map(|a| match a.strip_prefix('-') {
                Some("-version") => 1,
                Some(vs) if !vs.is_empty() && vs.chars().all(|c| c == 'V') => vs.len(),
                _ => 0,
            })
            .sum();
        let mut version_text = None;
        if version_count >= 1 {
            const PYTEST_API_VERSION: &str = "9.2.0";
            let msg = if version_count >= 2 {
                // Match upstream's two-line verbose format so tests that
                // fnmatch_lines("*This is pytest version*") pass.
                format!(
                    "pytest {}\nThis is pytest version {}, imported from pytest-rs-{}\n",
                    PYTEST_API_VERSION,
                    PYTEST_API_VERSION,
                    env!("CARGO_PKG_VERSION")
                )
            } else {
                format!("pytest {}\n", PYTEST_API_VERSION)
            };
            if version_count == 1 {
                return Err(format!("{}{}", crate::EXIT_ZERO_SENTINEL, msg));
            }
            version_text = Some(msg);
        }

        // Expand @file arguments: each arg of the form "@path" is replaced by
        // the lines of that file (stripping \r\n, skipping blank/comment lines).
        // This matches argparse's fromfile_prefix_chars='@' behaviour.
        let argv = {
            let mut expanded: Vec<String> = Vec::with_capacity(argv.len());
            for arg in argv {
                if let Some(path) = arg.strip_prefix('@') {
                    match std::fs::read_to_string(path) {
                        Ok(contents) => {
                            for line in contents.lines() {
                                let line = line.trim_end_matches('\r');
                                if !line.is_empty() {
                                    expanded.push(line.to_string());
                                }
                            }
                        }
                        Err(err) => {
                            return Err(format!("{}: error: {}: {}", Self::prog_name(), arg, err));
                        }
                    }
                } else {
                    expanded.push(arg);
                }
            }
            expanded
        };

        let blocked = Self::blocked_bundled_plugins(&argv)?;
        let mut cmd = Self::build_clap_command(&parser, &blocked);

        let (argv, plugin_args) = Self::partition_plugin_args(argv, &cmd);

        let effective_args = argv.clone();
        // `_mut`, not the consuming variant: `-h`/`--help` is now a plain
        // flag (see build_clap_command), so `cmd` must survive matching to
        // render its help text below.
        let matches = match cmd.try_get_matches_from_mut(argv) {
            Ok(matches) => matches,
            Err(err) => {
                // A short flag whose owning bundled plugin was just blocked
                // (`-p no:capture -s`) is unregistered, so clap rejects it
                // outright instead of deferring to apply_plugin_cli_args
                // (that path only defers unknown *long* `--flag` tokens).
                // Match pytest's argparse-style wording for this case.
                if err.kind() == clap::error::ErrorKind::UnknownArgument
                    && let Some(clap::error::ContextValue::String(arg)) =
                        err.get(clap::error::ContextKind::InvalidArg)
                {
                    return Err(format!(
                        "{}: error: unrecognized arguments: {arg}",
                        Self::prog_name()
                    ));
                }
                let msg = err.to_string();
                // Rewrite clap's verbose error for --override-ini missing value
                // to match pytest's argparse-style: "*: error: argument -o/--override-ini: ..."
                if msg.contains("override-ini")
                    && (msg.contains("required") || msg.contains("value"))
                {
                    return Err(format!(
                        "{}: error: argument -o/--override-ini: expected one argument",
                        Self::prog_name()
                    ));
                }
                return Err(msg);
            }
        };

        // Rendered eagerly (not deferred to the print site): `cmd` is local
        // to this function and clap's `render_help()` needs a live `&mut
        // Command`. Whether this actually gets printed, and in which form
        // (full vs. upstream's reduced "minimal help"), is decided later —
        // once conftest/plugin option registration has had a chance to
        // succeed or raise a UsageError (see engine/collect/mod.rs).
        let help_text = matches.get_flag("help").then(|| {
            let rendered = cmd.render_help().to_string().replace("Usage:", "usage:");
            Self::to_argparse_style_help(&rendered)
        });

        let (flags, values, plugin_opts) =
            Self::extract_match_flags_values(&matches, &parser, &blocked);

        let mut ini_overrides = HashMap::new();
        if let Some(overrides) = matches.get_many::<String>("override-ini") {
            for entry in overrides {
                // pytest rejects bare names: -o/--override-ini wants
                // option=value, not a lone option.
                let Some((name, value)) = entry.split_once('=') else {
                    return Err(format!(
                        "-o/--override-ini expects option=value style (got: '{entry}')."
                    ));
                };
                ini_overrides.insert(name.to_string(), value.to_string());
            }
        }

        // --confcutdir must point at an existing directory (upstream raises UsageError).
        if let Some(dir_val) = values.get("confcutdir") {
            let dir_path = if std::path::Path::new(dir_val).is_absolute() {
                std::path::PathBuf::from(dir_val)
            } else {
                cwd.join(dir_val)
            };
            if !dir_path.is_dir() {
                return Err(format!(
                    "--confcutdir must be a directory, given: {dir_val}"
                ));
            }
        }

        // minversion check: if the config requires a newer pytest than ours.
        // Compare against the pytest API version we track (9.2.0), not the
        // pytest-rs package version (0.0.5), since minversion targets pytest.
        {
            let required = ini_overrides
                .get("minversion")
                .or_else(|| ini_file.get("minversion"));
            if let Some(required) = required {
                // pytest API compatibility version (kept in sync with the
                // embedded pytest.__version__ shim).
                const PYTEST_COMPAT_VERSION: &str = "9.2.0";
                if !semver_ge(PYTEST_COMPAT_VERSION, required.trim()) {
                    let path = config_file_name
                        .as_ref()
                        .map(|n| rootdir.join(n).display().to_string())
                        .unwrap_or_default();
                    return Err(format!(
                        "{}: 'minversion' requires pytest-{}, actual pytest-{}",
                        path,
                        required.trim(),
                        PYTEST_COMPAT_VERSION
                    ));
                }
            }
        }

        // pytest's -v/-q and --verbosity=N all write the same signed
        // `option.verbose`. We keep verbose (level up) and quiet_level
        // (level down) split; --verbosity=N sets the level directly.
        let (verbose, quiet_level) = match matches
            .get_one::<String>("verbosity")
            .and_then(|v| v.trim().parse::<i32>().ok())
        {
            Some(level) if level >= 0 => (level as u8, 0),
            Some(level) => (0, (-level) as u8),
            // -v and -q count into the same signed level (`addopts = -q`
            // plus `-v` on the command line is level 0).
            None => {
                let level =
                    i32::from(matches.get_count("verbose")) - i32::from(matches.get_count("quiet"));
                if level >= 0 {
                    (level as u8, 0)
                } else {
                    (0, (-level) as u8)
                }
            }
        };

        Ok(Self {
            paths: matches
                .get_many::<String>("paths")
                .map(|vals| vals.cloned().collect())
                .unwrap_or_default(),
            verbose,
            quiet: quiet_level > 0,
            quiet_level,
            exitfirst: matches.get_flag("exitfirst"),
            collect_only: matches.get_flag("collect-only"),
            rootdir,
            invocation_dir: cwd,
            w_options: matches
                .get_many::<String>("pythonwarnings")
                .map(|vals| vals.cloned().collect())
                .unwrap_or_default(),
            plugin_opts,
            flags,
            values,
            ini_overrides,
            ini_file,
            config_file_name,
            ignored_config_files,
            toml_types,
            effective_args,
            plugin_args,
            invocation_args,
            reporter_delegated: std::sync::atomic::AtomicBool::new(false),
            help_text,
            version_text,
            plugin_option_help: String::new(),
        })
    }

    /// Check addopts args for an orphaned -o/--override-ini (one with no
    /// following value within the addopts args themselves).  Returns the clap-
    /// style error message if found, or None when the args are well-formed.
    fn check_addopts_override_ini(args: &[String]) -> Option<String> {
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg == "-o" || arg == "--override-ini" {
                let next = args.get(i + 1);
                // Missing value OR next token is another flag
                if next.is_none() || next.is_some_and(|s| s.starts_with('-')) {
                    return Some(
                        "error: argument -o/--override-ini: expected one argument".to_string(),
                    );
                }
                i += 2;
                continue;
            }
            i += 1;
        }
        None
    }
}
