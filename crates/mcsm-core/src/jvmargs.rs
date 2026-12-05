//! Filtrage des arguments JVM reçus par le protocole (Claude, PC distants).
//!
//! Certains arguments font exécuter un programme ou charger du code arbitraire
//! (`-javaagent`, `-XX:OnOutOfMemoryError=…`, `@fichier`…) : venant d'une requête, ils
//! transformeraient un simple réglage en exécution de commandes sur l'hôte. On n'accepte
//! donc que des formes connues et inoffensives. L'interface locale n'est pas filtrée.

/// Options `-XX:Nom=valeur` qui exécutent une commande ou lisent/écrivent un fichier choisi.
const DENIED_XX: [&str; 12] = [
    "OnError",
    "OnOutOfMemoryError",
    "Flags",
    "VMOptionsFile",
    "CompileCommandFile",
    "CompileCommand",
    "HeapDumpPath",
    "ErrorFile",
    "LogFile",
    "StartFlightRecording",
    "FlightRecorderOptions",
    "SharedArchiveFile",
];

/// Préfixes de propriétés système réservés à la JVM et aux bibliothèques (chargement de
/// classes, bibliothèques natives, configuration log4j, JMX…), comparés sans la casse.
const DENIED_PROPERTIES: [&str; 13] = [
    "java.",
    "javax.",
    "jdk.",
    "sun.",
    "com.sun.",
    "log4j",
    "polyglot.",
    "graal",
    "jna.",
    "jnr.",
    "nashorn",
    "mixin.",
    "org.graalvm",
];

/// Mots qui, n'importe où dans le nom d'une propriété, ouvrent un accès réseau ou chargent du
/// code : console JMX sans mot de passe (`com.sun.management.jmxremote.*`), JNDI (`Log4Shell`),
/// RMI, proxy par lequel passerait tout le trafic du serveur.
const DENIED_PROPERTY_WORDS: [&str; 5] = ["jmx", "jndi", "rmi", "proxy", "nonproxyhosts"];

/// Options longues sans danger.
const ALLOWED_LONG: [&str; 6] = [
    "--add-opens",
    "--add-exports",
    "--add-modules",
    "--enable-native-access",
    "--enable-preview",
    "--sun-misc-unsafe-memory-access",
];

/// Le nom désigne-t-il un fichier, un dossier, une URL, du code ou une commande ?
/// (`-XX:AOTCache=…`, `-XX:CRaCRestoreFrom=…`, `-Dlogback.configurationFile=…`…)
fn names_a_resource(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let suffix = [
        "file", "files", "path", "dir", "dirs", "url", "uri", "archive", "cache", "command",
        "library", "to", "from", "loader",
    ];
    let anywhere = ["agent", "crac", "script", "exec", "aot", "classpath"];
    suffix.iter().any(|w| n.ends_with(w))
        || anywhere.iter().any(|w| n.contains(w))
        || n.starts_with("on")
}

fn plain_value(v: &str) -> bool {
    v.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ',' | ':' | '%' | '+' | '-' | '*')
    })
}

/// `-Xlog[:quoi[:sortie[:…]]]` : la sortie ne peut être que la console. `-Xlog:gc:mcsm.toml`
/// écrirait le journal de la JVM par-dessus un fichier du serveur.
fn xlog_to_console(rest: &str) -> bool {
    if rest.is_empty() {
        return true;
    }
    let Some(spec) = rest.strip_prefix(':') else {
        return false;
    };
    spec.split(':').nth(1).is_none_or(|output| {
        matches!(
            output.to_ascii_lowercase().as_str(),
            "" | "stdout" | "stderr"
        )
    })
}

/// L'argument est-il autorisé quand il vient d'une requête ?
#[must_use]
pub fn is_safe(arg: &str) -> bool {
    let arg = arg.trim();
    if let Some(rest) = arg.strip_prefix("-XX:") {
        return match rest.split_once('=') {
            None => rest.starts_with(['+', '-']) && plain_value(rest),
            Some((name, value)) => {
                !DENIED_XX.contains(&name) && !names_a_resource(name) && plain_value(value)
            }
        };
    }
    if let Some(prop) = arg.strip_prefix("-D") {
        let key = prop.split_once('=').map_or(prop, |(k, _)| k);
        let lower = key.to_ascii_lowercase();
        return !key.is_empty()
            && !DENIED_PROPERTIES.iter().any(|p| lower.starts_with(p))
            && !DENIED_PROPERTY_WORDS.iter().any(|w| lower.contains(w))
            && !names_a_resource(key);
    }
    if let Some(log) = arg.strip_prefix("-Xlog") {
        return plain_value(log) && xlog_to_console(log);
    }
    if ["-Xms", "-Xmx", "-Xss", "-Xmn"]
        .iter()
        .any(|p| arg.strip_prefix(p).is_some_and(plain_value))
    {
        return true;
    }
    ALLOWED_LONG.iter().any(|p| {
        arg == *p
            || arg
                .strip_prefix(p)
                .and_then(|r| r.strip_prefix('='))
                .is_some_and(|v| {
                    v.chars()
                        .all(|c| plain_value(&c.to_string()) || matches!(c, '/' | '='))
                })
    }) || matches!(
        arg,
        "-server" | "-Xshare:auto" | "-Xshare:off" | "-Xshare:on"
    )
}

/// Premiers arguments refusés parmi les **nouveaux** (absents de `current`).
#[must_use]
pub fn rejected<'a>(requested: &'a [String], current: &[String]) -> Vec<&'a str> {
    requested
        .iter()
        .filter(|a| !current.contains(a) && !is_safe(a))
        .map(String::as_str)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_tuning_flags() {
        for ok in [
            "-XX:+UseG1GC",
            "-XX:MaxGCPauseMillis=200",
            "-XX:G1NewSizePercent=30",
            "-XX:MaxDirectMemorySize=2G",
            "-XX:ReservedCodeCacheSize=256M",
            "-XX:InitiatingHeapOccupancyPercent=15",
            "-Dusing.aikars.flags=https://mcflags.emc.gs",
            "-Dfml.queryResult=confirm",
            "-Xss2M",
            "-Xlog:gc*:stdout",
            "-Xlog:gc",
            "-Xlog:gc*:stderr:uptime",
            "-Dfile.encoding=UTF-8",
            "--add-opens=java.base/java.lang=ALL-UNNAMED",
            "--enable-native-access=ALL-UNNAMED",
        ] {
            assert!(is_safe(ok), "{ok}");
        }
    }

    #[test]
    fn refuses_code_execution() {
        for bad in [
            "-javaagent:/tmp/x.jar",
            "-agentpath:/tmp/x.so",
            "-XX:OnOutOfMemoryError=reboot",
            "-XX:OnError=sh -c id",
            "-XX:HeapDumpPath=/home/joueur/.bashrc",
            "-Djava.library.path=/tmp",
            "-Dlog4j2.configurationFile=http://x",
            "@/tmp/args",
            "-cp",
            "/tmp/evil.jar",
            "-Xlog:gc:file=/home/joueur/.profile",
            "--module-path=/tmp",
            "-agentlib:jdwp=transport=dt_socket,server=y,address=*:5005",
            "-Xrunjdwp:transport=dt_socket",
            "-XX:AOTCache=evil.aot",
            "-XX:CRaCRestoreFrom=img",
            "-Dlogback.configurationFile=x.xml",
            "-Dmy.plugin.dir=x",
            "-XX:OnOutOfMemoryError=reboot",
            // Console JMX sans mot de passe : exécution de code à distance.
            "-Dcom.sun.management.jmxremote",
            "-Dcom.sun.management.jmxremote.port=9999",
            "-Dcom.sun.management.jmxremote.authenticate=false",
            // Journal de la JVM écrit par-dessus un fichier du serveur.
            "-Xlog:gc:mcsm.toml",
            "-Xlog:gc:server.properties",
            // Casse, JNDI, proxy, moteurs de script.
            "-DLog4jContextSelector=x",
            "-Djndi.x=1",
            "-Dhttp.proxyHost=evil.example",
            "-Dhttps.proxyPort=8080",
            "-Dpolyglot.engine.WarnInterpreterOnly=false",
        ] {
            assert!(!is_safe(bad), "{bad}");
        }
        let current = vec!["-javaagent:/opt/legit.jar".to_owned()];
        let requested = vec![
            "-javaagent:/opt/legit.jar".to_owned(),
            "-XX:OnError=x".to_owned(),
        ];
        assert_eq!(rejected(&requested, &current), ["-XX:OnError=x"]);
    }
}
