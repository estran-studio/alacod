//! Tests de bout en bout de la CLI `alacod` (lint --json, describe, new, new-content, test) et du
//! gabarit `templates/starter`. Chaque test travaille dans un dossier temporaire : jamais dans
//! l'engine.
//!
//! Rapides (joués par `make test_crates`) : tout sauf `alacod test`, qui compile et lance
//! l'engine (`#[ignore]`, `make test_alacod_cli`).

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

fn alacod() -> Command {
    Command::new(env!("CARGO_BIN_EXE_alacod"))
}

fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Dossier temporaire unique, supprimé à la fin du test.
struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "alacod-cli-{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(mut cmd: Command) -> Output {
    cmd.output().expect("alacod se lance")
}

/// `alacod new <nom> --engine <engine>` dans `tmp`.
fn new_game(tmp: &Tmp, name: &str, extra: &[&str]) -> Output {
    let mut cmd = alacod();
    cmd.current_dir(&tmp.0)
        .args(["new", name, "--engine"])
        .arg(engine_root())
        .args(extra);
    run(cmd)
}

fn lint_json(dir: &Path) -> (bool, serde_json::Value) {
    let mut cmd = alacod();
    cmd.args(["lint", "--json"]).arg(dir);
    let out = run(cmd);
    let json = serde_json::from_str(&text(&out.stdout)).expect("lint --json donne du JSON");
    (out.status.success(), json)
}

// ---------------------------------------------------------------------------------------
// Gabarit
// ---------------------------------------------------------------------------------------

#[test]
fn starter_template_lints_clean() {
    // Garde-fou : si le format du contenu change, le gabarit doit suivre (docs/conventions.md §3).
    let (ok, json) = lint_json(&engine_root().join("templates/starter"));
    assert!(ok, "templates/starter ne passe plus le lint : {json}");
    assert_eq!(json["errors"], serde_json::json!([]));
}

#[test]
fn starter_template_has_no_license_registry_and_declares_a_test_arena() {
    let starter = engine_root().join("templates/starter");
    assert!(!starter.join("assets/assets.yaml").exists());
    let manifest = std::fs::read_to_string(starter.join("assets/game.ron")).unwrap();
    assert!(
        manifest.contains("generate_template"),
        "armes jouées dans le testbed sinon"
    );
}

// ---------------------------------------------------------------------------------------
// lint --json et découverte du jeu
// ---------------------------------------------------------------------------------------

#[test]
fn lint_json_reports_errors_with_file_and_exit_code() {
    let tmp = Tmp::new("lint");
    assert!(new_game(&tmp, "demo", &[]).status.success());
    let game = tmp.0.join("demo");
    let (ok, json) = lint_json(&game);
    assert!(ok);
    assert_eq!(json["game"], "demo");

    // Casse une valeur : l'erreur nomme le fichier et fait échouer la commande.
    let player = game.join("assets/ZombieShooter/Sprites/Character/player_config.ron");
    let broken =
        std::fs::read_to_string(&player)
            .unwrap()
            .replacen("max_speed: \"", "max_speed: \"-1", 1);
    std::fs::write(&player, broken).unwrap();
    let (ok, json) = lint_json(&game);
    assert!(
        !ok,
        "une erreur de contenu doit donner un code de sortie non nul"
    );
    let errors = json["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{json}");
    assert_eq!(errors[0]["kind"], "OutOfRange");
    assert!(errors[0]["file"]
        .as_str()
        .unwrap()
        .contains("player_config.ron"));
}

#[test]
fn lint_finds_the_game_from_a_subfolder_and_fails_outside_a_game() {
    let tmp = Tmp::new("discover");
    assert!(new_game(&tmp, "demo", &[]).status.success());

    for sub in ["demo", "demo/assets", "demo/assets/characters"] {
        let mut cmd = alacod();
        cmd.current_dir(tmp.0.join(sub)).arg("lint");
        let out = run(cmd);
        assert!(out.status.success(), "depuis {sub} : {}", text(&out.stderr));
    }

    let mut cmd = alacod();
    cmd.current_dir(&tmp.0).arg("lint");
    let out = run(cmd);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("aucun jeu alacod trouvé"));
}

// ---------------------------------------------------------------------------------------
// describe
// ---------------------------------------------------------------------------------------

#[test]
fn describe_lists_kinds_and_gives_the_exhaustive_schema() {
    let tmp = Tmp::new("describe");
    assert!(new_game(&tmp, "demo", &[]).status.success());
    let game = tmp.0.join("demo");

    let mut cmd = alacod();
    cmd.arg("describe").arg(&game);
    let overview = text(&run(cmd).stdout);
    for kind in ["Character", "Weapon", "Map"] {
        assert!(overview.contains(kind), "{overview}");
    }

    let mut cmd = alacod();
    cmd.args(["describe"]).arg(&game).arg("Weapon");
    let weapon = text(&run(cmd).stdout);
    assert!(
        weapon.contains("schéma (tous les champs possibles)"),
        "{weapon}"
    );
    assert!(weapon.contains("firing_rate"), "{weapon}");
    assert!(
        weapon.contains("lint : > 0"),
        "les plages du lint doivent apparaître :\n{weapon}"
    );
    assert!(weapon.contains("Fixed"), "{weapon}");

    // Sans chemin : `Item` n'est pas un dossier, donc un kind.
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["describe", "Character"]);
    assert!(text(&run(cmd).stdout).contains("asset_name_ref"));

    let mut cmd = alacod();
    cmd.arg("describe").arg(&game).args(["Weapon", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&text(&run(cmd).stdout)).unwrap();
    assert!(json["schema"]["$defs"].is_object() || json["schema"]["properties"].is_object());

    let mut cmd = alacod();
    cmd.arg("describe").arg(&game).arg("Inexistant");
    let out = run(cmd);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("absent de demo"));
}

/// C-8 (§134) : `describe SpriteSheet` montre le champ `display_scale` (facteur d'affichage d'une clé au sol).
#[test]
fn describe_sprite_sheet_shows_the_display_scale_field() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/key_visual_given");
    let mut cmd = alacod();
    cmd.arg("describe").arg(&fixture).arg("SpriteSheet");
    let out = text(&run(cmd).stdout);
    assert!(out.contains("display_scale"), "{out}");
}

// ---------------------------------------------------------------------------------------
// new
// ---------------------------------------------------------------------------------------

#[test]
fn new_creates_a_lint_clean_game_with_agent_config() {
    let tmp = Tmp::new("new");
    let out = new_game(&tmp, "mon-jeu", &[]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let game = tmp.0.join("mon-jeu");

    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "src/main.rs",
        "CLAUDE.md",
        "README.md",
        ".claude/settings.json",
        "assets/game.ron",
        "assets/maps/arena.ldtk",
    ] {
        assert!(game.join(file).exists(), "{file} manquant");
    }
    assert!(!game.join("assets/assets.yaml").exists());

    let cargo = std::fs::read_to_string(game.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("name = \"mon-jeu\""));
    assert!(cargo.contains(&format!(
        "path = \"{}/crates/game\"",
        engine_root().display()
    )));
    assert!(cargo.contains("[workspace]") && cargo.contains("[patch.crates-io]"));
    assert!(!cargo.contains("{{"), "placeholder non remplacé :\n{cargo}");

    let readme = std::fs::read_to_string(game.join("README.md")).unwrap();
    assert!(readme.starts_with("# mon-jeu"), "README : nom non remplacé");
    assert!(readme.contains("Parsec"), "README : aide manette absente");

    for file in ["src/main.rs", "CLAUDE.md", "README.md", "assets/game.ron"] {
        let text = std::fs::read_to_string(game.join(file)).unwrap();
        assert!(!text.contains("{{"), "{file} : placeholder non remplacé");
        assert!(
            !text.contains("testbed") || file == "assets/game.ron",
            "{file} cite le testbed"
        );
    }
    let manifest = std::fs::read_to_string(game.join("assets/game.ron")).unwrap();
    assert!(manifest.contains("name: \"mon-jeu\""));

    let (ok, json) = lint_json(&game);
    assert!(ok, "{json}");
}

/// Un nom de jeu qui commence par un chiffre : le dossier et `game.ron` gardent le nom, le paquet et le
/// binaire cargo reçoivent `jeu-<nom>` (Cargo refuse un nom de paquet qui commence par un chiffre).
#[test]
fn new_accepts_a_numeric_game_name_with_a_valid_cargo_package() {
    let tmp = Tmp::new("new-numeric");
    let out = new_game(&tmp, "2048", &[]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let game = tmp.0.join("2048");

    let cargo = std::fs::read_to_string(game.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("name = \"jeu-2048\""), "{cargo}");
    assert!(!cargo.contains("{{"), "placeholder non remplacé :\n{cargo}");
    assert_eq!(
        content::launch::package_name(&cargo).as_deref(),
        Some("jeu-2048"),
        "`alacod sandbox` lance le paquet du Cargo.toml"
    );
    // Cargo lui-même accepte le manifeste (pas de résolution : `--no-deps`).
    let metadata = Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .arg("--manifest-path")
        .arg(game.join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(metadata.status.success(), "{}", text(&metadata.stderr));
    assert!(text(&metadata.stdout).contains("\"name\":\"jeu-2048\""));

    let manifest = std::fs::read_to_string(game.join("assets/game.ron")).unwrap();
    assert!(manifest.contains("name: \"2048\""));
    let main = std::fs::read_to_string(game.join("src/main.rs")).unwrap();
    assert!(main.contains("from_env(\"2048\")"), "titre = nom du jeu");
    assert!(!main.contains("{{"));

    let (ok, json) = lint_json(&game);
    assert!(ok, "{json}");

    // Un nom de jeu valide pour Cargo garde son nom de paquet.
    assert!(new_game(&tmp, "demo", &[]).status.success());
    let cargo = std::fs::read_to_string(tmp.0.join("demo/Cargo.toml")).unwrap();
    assert!(cargo.contains("name = \"demo\""));
}

#[test]
fn new_rejects_bad_names_and_existing_folders() {
    let tmp = Tmp::new("new-bad");
    for bad in ["Mon_Jeu", "-jeu", "_jeu", "a b", "2Jeu", ""] {
        let out = new_game(&tmp, bad, &[]);
        assert!(!out.status.success(), "« {bad} » aurait dû être refusé");
    }
    assert!(new_game(&tmp, "demo", &[]).status.success());
    let again = new_game(&tmp, "demo", &[]);
    assert!(!again.status.success());
    assert!(text(&again.stderr).contains("existe déjà"));
}

#[test]
fn new_with_git_writes_git_dependencies_pinned_to_a_revision() {
    let tmp = Tmp::new("new-git");
    let out = new_game(&tmp, "demo", &["--git", "--rev", "abc1234"]);
    // L'engine de test est un dépôt git avec `origin` ; sans lui, la commande échoue proprement.
    if !out.status.success() {
        assert!(text(&out.stderr).contains("git"), "{}", text(&out.stderr));
        return;
    }
    let cargo = std::fs::read_to_string(tmp.0.join("demo/Cargo.toml")).unwrap();
    assert!(cargo.contains("git = \""), "{cargo}");
    assert!(cargo.contains("rev = \"abc1234\""), "{cargo}");
    assert!(
        !cargo.contains("path = \""),
        "aucune dépendance par chemin avec --git :\n{cargo}"
    );
}

// ---------------------------------------------------------------------------------------
// new-content
// ---------------------------------------------------------------------------------------

fn game_with_content(tmp: &Tmp) -> PathBuf {
    assert!(new_game(tmp, "demo", &[]).status.success());
    tmp.0.join("demo")
}

#[test]
fn new_content_copies_a_file_for_per_file_kinds() {
    let tmp = Tmp::new("nc-file");
    let game = game_with_content(&tmp);
    let mut cmd = alacod();
    cmd.current_dir(&game)
        .args(["new-content", "Character", "costaud", "--from", "dummy"]);
    let out = run(cmd);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );

    let created = std::fs::read_to_string(game.join("assets/characters/costaud.ron")).unwrap();
    assert!(
        created.contains("asset_name_ref: \"costaud\""),
        "l'id doit être réécrit"
    );
    assert!(created.starts_with("// Character « costaud »"));
    let (ok, json) = lint_json(&game);
    assert!(ok, "{json}");
}
/// X-6b (§119) : `describe Character` liste l'option `zigzag` de `Charge` et le behavior `ReturnHome`.
#[test]
fn describe_lists_zigzag_and_return_home() {
    let tmp = Tmp::new("describe-zigzag");
    let game = game_with_content(&tmp);
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["describe", "Character"]);
    let schema = text(&run(cmd).stdout);
    for word in ["zigzag", "amplitude", "period", "ReturnHome", "max_frames"] {
        assert!(schema.contains(word), "{word} absent : {schema}");
    }
}

/// C-9 (§136) : `describe Character` liste le behavior `ClearShot` et ses options.
#[test]
fn describe_lists_clear_shot() {
    let tmp = Tmp::new("describe-clear-shot");
    let game = game_with_content(&tmp);
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["describe", "Character"]);
    let schema = text(&run(cmd).stdout);
    for word in ["ClearShot", "radius", "max_frames"] {
        assert!(schema.contains(word), "{word} absent : {schema}");
    }
}

/// X-6c (§120) : `describe Character` liste le behavior `TakeCover` et ses options.
#[test]
fn describe_lists_take_cover() {
    let tmp = Tmp::new("describe-take-cover");
    let game = game_with_content(&tmp);
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["describe", "Character"]);
    let schema = text(&run(cmd).stdout);
    for word in ["TakeCover", "hold", "reload", "radius"] {
        assert!(schema.contains(word), "{word} absent : {schema}");
    }
}

/// M-1b (§112) : `describe Character` liste `prop` (avec son défaut) et `new-content --from` accepte un prop comme modèle
/// (le champ est copié, le lint reste vert).
#[test]
fn describe_lists_prop_and_new_content_accepts_a_prop_model() {
    let tmp = Tmp::new("nc-prop");
    let game = game_with_content(&tmp);

    let mut cmd = alacod();
    cmd.current_dir(&game).args(["describe", "Character"]);
    let schema = text(&run(cmd).stdout);
    assert!(schema.contains("prop"), "{schema}");
    assert!(schema.contains("cover"), "{schema}");

    let dummy = std::fs::read_to_string(game.join("assets/characters/dummy.ron")).unwrap();
    let model = dummy
        .replacen("asset_name_ref: \"dummy\"", "asset_name_ref: \"caisse\"", 1)
        .replacen("\n(\n", "\n(\n    prop: true,\n", 1);
    assert!(
        model.contains("prop: true,"),
        "le modèle doit porter `prop: true`"
    );
    std::fs::write(game.join("assets/characters/caisse.ron"), model).unwrap();
    let (ok, json) = lint_json(&game);
    assert!(ok, "le modèle prop doit passer le lint : {json}");

    let mut cmd = alacod();
    cmd.current_dir(&game)
        .args(["new-content", "Character", "malle", "--from", "caisse"]);
    let out = run(cmd);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let created = std::fs::read_to_string(game.join("assets/characters/malle.ron")).unwrap();
    assert!(created.contains("prop: true,"), "{created}");
    assert!(created.contains("asset_name_ref: \"malle\""), "{created}");
    let (ok, json) = lint_json(&game);
    assert!(ok, "{json}");
}

#[test]
fn new_content_adds_an_entry_to_a_table_kind() {
    let tmp = Tmp::new("nc-table");
    let game = game_with_content(&tmp);
    let weapons = game.join("assets/ZombieShooter/Sprites/Character/weapons.ron");
    let before = std::fs::read_to_string(&weapons).unwrap();

    let mut cmd = alacod();
    cmd.current_dir(&game)
        .args(["new-content", "Weapon", "super_gun", "--from", "pistol"]);
    let out = run(cmd);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );

    let after = std::fs::read_to_string(&weapons).unwrap();
    assert!(after.contains("\"super_gun\": ("));
    assert!(after.starts_with(before.lines().next().unwrap()));
    assert_eq!(
        after.matches("\"pistol\": (").count(),
        1,
        "le modèle ne doit pas être touché"
    );
    assert!(after.contains("name: \"super_gun\""));
    let (ok, json) = lint_json(&game);
    assert!(ok, "{json}");

    // Le nouveau contenu est connu de `describe`.
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["describe", "Weapon"]);
    assert!(text(&run(cmd).stdout).contains("super_gun"));
}

#[test]
fn new_content_refuses_bad_requests_without_touching_files() {
    let tmp = Tmp::new("nc-bad");
    let game = game_with_content(&tmp);
    let snapshot = |dir: &Path| {
        let mut files = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    files.push((p.clone(), std::fs::metadata(&p).unwrap().len()));
                }
            }
        }
        files.sort();
        files
    };
    let before = snapshot(&game);

    for (args, needle) in [
        (vec!["Weapon", "pistol"], "existe déjà"),
        (vec!["Weapon", "Bad-Id"], "invalide"),
        (vec!["Item", "x"], "absent de demo"),
        (vec!["Map", "x"], "pas de création par modèle"),
        (vec!["Weapon", "x", "--from", "inconnu"], "inconnu"),
    ] {
        let mut cmd = alacod();
        cmd.current_dir(&game).arg("new-content").args(&args);
        let out = run(cmd);
        assert!(!out.status.success(), "{args:?} aurait dû échouer");
        assert!(
            text(&out.stderr).contains(needle),
            "{args:?} : {}",
            text(&out.stderr)
        );
    }
    assert_eq!(snapshot(&game), before, "un refus ne doit rien écrire");
}

// ---------------------------------------------------------------------------------------
// test (lent : compile et lance l'engine) — `make test_alacod_cli`
// ---------------------------------------------------------------------------------------

#[test]
#[ignore = "compile l'engine en profil headless : make test_alacod_cli"]
fn test_command_plays_generated_scenarios_of_a_game_outside_the_engine() {
    let tmp = Tmp::new("test-cmd");
    let game = game_with_content(&tmp);

    let mut cmd = alacod();
    cmd.current_dir(&game)
        .args(["new-content", "Weapon", "super_gun", "--from", "pistol"]);
    assert!(run(cmd).status.success());

    // Liste : l'arme nouvelle est testable.
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["test", "--list"]);
    let listed = text(&run(cmd).stdout);
    assert!(listed.contains("weapon_super_gun"), "{listed}");

    // Verdict vert, en JSON : une attente, jouée sur la carte du jeu, rien écrit dans l'engine.
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["test", "super_gun", "--json"]);
    let out = run(cmd);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let line = text(&out.stdout)
        .lines()
        .rev()
        .find(|l| l.starts_with('['))
        .unwrap()
        .to_string();
    let results: Vec<serde_json::Value> = serde_json::from_str(&line).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["expectations_ok"], true);
    assert_eq!(results[0]["expectations"], 1);
    assert!(results[0]["hits"].as_u64().unwrap() >= 1);
    assert!(game.join("tests/generated/weapon_super_gun.ron").exists());

    // Une arme qui ne fait aucun dégât échoue, avec un code de sortie non nul.
    let weapons = game.join("assets/ZombieShooter/Sprites/Character/weapons.ron");
    let text_ron = std::fs::read_to_string(&weapons).unwrap();
    let i = text_ron.find("\"super_gun\": (").unwrap();
    let (head, tail) = text_ron.split_at(i);
    let broken = format!("{head}{}", regex_free_replace_damage(tail));
    std::fs::write(&weapons, broken).unwrap();
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["test", "super_gun"]);
    let out = run(cmd);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    assert!(text(&out.stdout).contains("ÉCHEC"));

    // Sujet inconnu : message qui liste les sujets, code de sortie non nul.
    let mut cmd = alacod();
    cmd.current_dir(&game).args(["test", "n_existe_pas"]);
    let out = run(cmd);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("aucun sujet"));
}

#[test]
#[ignore = "joue un jeu externe à deux : make test_alacod_external"]
fn test_command_compares_written_external_two_player_scenarios() {
    let tmp = Tmp::new("written");
    assert!(new_game(&tmp, "demo", &[]).status.success());
    let game = tmp.0.join("demo");
    let scenarios = game.join("tests/scenarios");
    std::fs::create_dir_all(&scenarios).unwrap();
    let path = scenarios.join("duo.ron");
    let source = r#"Scenario(
        game: "demo",
        map: "maps/arena.ldtk",
        frames: 90,
        players: [
            (inputs: [(from: 1, to: 30, buttons: [], pan: (100, 0))]),
            (inputs: [(from: 1, to: 30, buttons: [], pan: (-100, 0))]),
        ],
        expect: [
            PlayerAlive(handle: 0, at_frame: 60),
            PlayerAlive(handle: 1, at_frame: 60),
        ],
    )"#;
    std::fs::write(&path, source).unwrap();
    let play = |extra: &[&str]| {
        let mut cmd = alacod();
        cmd.args(["test"])
            .arg(&game)
            .args(["scenarios/duo"])
            .args(extra);
        let out = run(cmd);
        eprintln!(
            "alacod test scenarios/duo {extra:?} => {}\n{}{}",
            out.status,
            text(&out.stdout),
            text(&out.stderr)
        );
        out
    };
    let missing = play(&[]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        text(&missing.stdout).contains("trace manquante"),
        "{}",
        text(&missing.stdout)
    );
    let blessed = play(&["--bless"]);
    assert!(blessed.status.success(), "{}", text(&blessed.stderr));
    let trace = path.with_extension("trace");
    let golden = std::fs::read_to_string(&trace).unwrap();
    let replay = play(&[]);
    assert!(replay.status.success(), "{}", text(&replay.stdout));
    assert!(
        text(&replay.stdout).contains("1 scénario(s) joué(s), 1 trace(s) comparée(s), 0 échec(s)")
    );
    let mut cmd = alacod();
    cmd.args(["test"]).arg(&game).arg("--json");
    let all = run(cmd);
    assert!(
        all.status.success(),
        "{}{}",
        text(&all.stdout),
        text(&all.stderr)
    );
    let results: Vec<serde_json::Value> = serde_json::from_slice(&all.stdout).unwrap();
    let authored = results
        .iter()
        .find(|r| r["scenario"] == "scenarios/duo")
        .unwrap();
    assert_eq!(authored["expectations"], 2);
    assert_eq!(authored["expectations_ok"], true);
    assert_eq!(authored["trace"], "ok");
    assert_eq!(authored["trace_compared"], true);
    assert!(results
        .iter()
        .filter(|r| r["scenario"] != "scenarios/duo")
        .all(|r| r["trace"] == "ignorée"));
    std::fs::write(&trace, "trace altérée\n").unwrap();
    let different = play(&[]);
    assert_eq!(different.status.code(), Some(1));
    assert!(text(&different.stdout).contains("trace différente"));
    // Une trace correcte ne cache pas une attente échouée ; --bless n'est pas un passe-droit.
    std::fs::write(&trace, &golden).unwrap();
    std::fs::write(
        &path,
        source.replace("PlayerAlive(handle: 1", "PlayerDead(handle: 1"),
    )
    .unwrap();
    let failed = play(&["--bless"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(text(&failed.stdout).contains("PlayerDead"));
    assert!(text(&failed.stdout).contains("trace non bénie"));
    assert_eq!(std::fs::read_to_string(&trace).unwrap(), golden);
    // Un écrit invalide avant duo dans le tri reste un résultat faux, pas un arrêt du lot.
    std::fs::write(&path, source).unwrap();
    let invalid = scenarios.join("aaa_invalide.ron");
    std::fs::write(&invalid, "Scenario(").unwrap();
    let mut cmd = alacod();
    cmd.args(["test"])
        .arg(&game)
        .args(["aaa_invalide", "duo", "--json"]);
    let malformed = run(cmd);
    assert_eq!(malformed.status.code(), Some(1));
    let malformed_results: Vec<serde_json::Value> =
        serde_json::from_slice(&malformed.stdout).unwrap();
    let invalid_result = malformed_results
        .iter()
        .find(|r| r["scenario"] == "scenarios/aaa_invalide")
        .unwrap();
    assert_eq!(invalid_result["ok"], false);
    assert_eq!(invalid_result["played"], false);
    assert!(invalid_result["failures"][0]
        .as_str()
        .unwrap()
        .contains("RON invalide"));
    assert!(malformed_results
        .iter()
        .any(|r| r["scenario"] == "scenarios/duo" && r["ok"] == true));
    std::fs::write(&invalid, [0xff]).unwrap();
    let mut cmd = alacod();
    cmd.args(["test"]).arg(&game).args(["aaa_invalide", "duo"]);
    let unreadable = run(cmd);
    assert_eq!(unreadable.status.code(), Some(1));
    assert!(text(&unreadable.stdout)
        .contains("1 scénario(s) joué(s), 1 trace(s) comparée(s), 1 échec(s)"));
    std::fs::remove_file(invalid).unwrap();
    // Un générateur sans cible ne doit ni bloquer un id écrit, ni effacer les générés.
    std::fs::write(&path, source).unwrap();
    let generated_id = results
        .iter()
        .find(|r| r["scenario"] != "scenarios/duo")
        .unwrap()["scenario"]
        .as_str()
        .unwrap();
    let generated_path = game
        .join("tests/generated")
        .join(format!("{generated_id}.ron"));
    let generated_source = std::fs::read_to_string(&generated_path).unwrap();
    let manifest = game.join("assets/game.ron");
    let manifest_source = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        manifest_source.replace(
            "generate_template: (map: \"maps/arena.ldtk\"",
            "generate_template: (map: \"maps/arene_vide.ldtk\"",
        ),
    )
    .unwrap();
    assert!(play(&["--bless"]).status.success());
    let mut cmd = alacod();
    cmd.args(["test"]).arg(&game).arg("duo");
    let short_id = run(cmd);
    assert!(
        short_id.status.success(),
        "{}{}",
        text(&short_id.stdout),
        text(&short_id.stderr)
    );
    let mut cmd = alacod();
    cmd.args(["test"]).arg(&game);
    let generation_failed = run(cmd);
    assert_eq!(generation_failed.status.code(), Some(1));
    assert!(text(&generation_failed.stdout).contains("trace ok"));
    assert!(text(&generation_failed.stdout)
        .contains("1 scénario(s) joué(s), 1 trace(s) comparée(s), 1 échec(s)"));
    assert!(text(&generation_failed.stderr).contains("alacod-gen"));
    assert_eq!(
        std::fs::read_to_string(generated_path).unwrap(),
        generated_source
    );
}

/// T-3b (§ 123) : `alacod test <jeu> --tag rapide` ne joue que les scénarios écrits étiquetés, et ne touche
/// **pas** aux scénarios générés du jeu (revue de 071ce9a4 : la génération sautée purgeait `tests/generated`).
#[test]
#[ignore = "joue un jeu externe : make test_alacod_external"]
fn test_tag_plays_only_tagged_written_scenarios_and_keeps_generated_ones() {
    let tmp = Tmp::new("tag");
    assert!(new_game(&tmp, "demo", &[]).status.success());
    let game = tmp.0.join("demo");
    let scenarios = game.join("tests/scenarios");
    std::fs::create_dir_all(&scenarios).unwrap();
    let written = |tags: &str| {
        format!(
            r#"Scenario(
        {tags}
        game: "demo",
        map: "maps/arena.ldtk",
        frames: 30,
        players: [(inputs: [(from: 1, to: 20, buttons: [], pan: (100, 0))])],
        expect: [PlayerAlive(handle: 0, at_frame: 20)],
    )"#
        )
    };
    std::fs::write(scenarios.join("court.ron"), written(r#"tags: ["rapide"],"#)).unwrap();
    std::fs::write(scenarios.join("long.ron"), written("")).unwrap();
    // Un scénario généré d'avant (sa trace comprise) doit survivre au jeu court.
    let generated = game.join("tests/generated");
    std::fs::create_dir_all(&generated).unwrap();
    std::fs::write(generated.join("weapon_temoin.ron"), "témoin").unwrap();
    std::fs::write(generated.join("weapon_temoin.trace"), "témoin").unwrap();

    let play = |extra: &[&str]| {
        let mut cmd = alacod();
        cmd.args(["test"])
            .arg(&game)
            .args(["--tag", "rapide"])
            .args(extra);
        let out = run(cmd);
        eprintln!(
            "alacod test --tag rapide {extra:?} => {}\n{}{}",
            out.status,
            text(&out.stdout),
            text(&out.stderr)
        );
        out
    };
    assert!(play(&["--bless"]).status.success());
    let out = play(&[]);
    assert!(out.status.success());
    let stdout = text(&out.stdout);
    assert!(stdout.contains("scenarios/court"), "{stdout}");
    assert!(!stdout.contains("scenarios/long"), "{stdout}");
    assert!(stdout.contains("1 scénario(s) joué(s), 1 trace(s) comparée(s), 0 échec(s)"));
    assert!(scenarios.join("court.trace").exists());
    assert!(!scenarios.join("long.trace").exists());
    assert_eq!(
        std::fs::read_to_string(generated.join("weapon_temoin.ron")).unwrap(),
        "témoin"
    );
    assert!(generated.join("weapon_temoin.trace").exists());
}

/// Remplace la première valeur de `damage: "…"` de `text` par `"0.0"`.
fn regex_free_replace_damage(text: &str) -> String {
    let key = "damage: \"";
    let start = text.find(key).unwrap() + key.len();
    let end = start + text[start..].find('"').unwrap();
    format!("{}0.0{}", &text[..start], &text[end..])
}

// ---------------------------------------------------------------------------------------
// bac à sable d'un jeu créé par `alacod new` (SB-4) — `make test_alacod_cli`
// ---------------------------------------------------------------------------------------

/// Dossier `target` de la construction du jeu créé : `CARGO_TARGET_DIR` (rendu absolu : cargo
/// tourne dans le dossier du jeu) ou le `target/` du jeu. Partager celui de l'engine évite de
/// recompiler bevy et les crates de l'engine pour chaque jeu d'essai.
fn game_target_dir(game: &Path) -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => std::env::current_dir().unwrap().join(dir),
        None => game.join("target"),
    }
}

/// Un port local libre (la fenêtre entre la libération et la réutilisation est négligeable ici).
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// `alacod remote <args>` sur `port`, tuée si elle dépasse `deadline` (échéance monotone : la commande a
/// elle-même un délai de requête de 10 s, qui ne doit pas dépasser le temps restant).
/// `Err` : le binaire ne se lance pas, ou échéance dépassée.
fn remote(port: u16, args: &[&str], deadline: Instant) -> Result<Output, String> {
    let mut child = alacod()
        .arg("remote")
        .args(args)
        .env("ALACOD_REMOTE_PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("alacod ne se lance pas : {e}"))?;
    // Lecteurs dédiés : un tube plein ne doit pas bloquer la commande jusqu'à l'échéance.
    fn drain<R: std::io::Read + Send + 'static>(mut r: R) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            buf
        })
    }
    let out = drain(child.stdout.take().unwrap());
    let err = drain(child.stderr.take().unwrap());
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("alacod remote {args:?} : échéance dépassée"));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    Ok(Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// Le jeu lancé : tué et attendu au `Drop`, sur tout chemin (assertion, JSON invalide).
struct Game(std::process::Child);

impl Drop for Game {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `alacod new demo`, compilation, `--sandbox` headless : le profil `arene` du gabarit ouvre l'arène vide
/// (`maps/arene_vide.ldtk`, §90) et pose le joueur **sans une ligne de code ajoutée** au jeu créé ; `alacod
/// remote` le pilote. Commande équivalente à la main : voir `docs/conventions.md` §88.
#[test]
#[ignore = "compile un jeu créé hors de l'engine (≈ 10 min à froid) : make test_alacod_cli"]
fn new_game_opens_its_sandbox_without_any_added_code() {
    let tmp = Tmp::new("sandbox-e2e");
    let out = new_game(&tmp, "demo", &[]);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let game = tmp.0.join("demo");

    // Le jeu créé ne contient que du gabarit : un seul fichier Rust, qui ne dit pas « sandbox ».
    let main = std::fs::read_to_string(game.join("src/main.rs")).unwrap();
    assert!(
        !main.to_lowercase().contains("sandbox"),
        "main.rs parle de sandbox"
    );
    let rust_files: Vec<_> = std::fs::read_dir(game.join("src"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(rust_files, ["main.rs"]);

    // Compilation headless : le profil `headless` de l'engine, redéclaré en ligne de commande
    // (le jeu est son propre workspace et ne le porte pas).
    let target = game_target_dir(&game);
    let build = Command::new("cargo")
        .current_dir(&game)
        .env("CARGO_TARGET_DIR", &target)
        .args([
            "build",
            "--no-default-features",
            "--features",
            "native",
            "--profile",
            "headless",
            "--config",
            "profile.headless.inherits=\"dev\"",
            "--config",
            "profile.headless.opt-level=1",
            "--config",
            "profile.headless.debug=\"line-tables-only\"",
            "--config",
            "profile.headless.package.\"*\".opt-level=3",
        ])
        .output()
        .expect("cargo se lance");
    assert!(build.status.success(), "{}", text(&build.stderr));

    // `--sandbox` **sans autre option** (`--local-port` et `--players` ont leurs valeurs par défaut) :
    // arène du gabarit, profil `arene`, frames comptées par la trace d'état (`ALACOD_EXIT_AT_FRAME`
    // exige `ALACOD_STATE_TRACE`), le jeu s'arrête de lui-même. `Game` le tue au `Drop`.
    let port = free_port();
    let trace = tmp.0.join("trace.txt");
    let mut game_proc = Game(
        Command::new(target.join("headless/demo"))
            .current_dir(&game)
            .arg("--sandbox")
            .env("ALACOD_HEADLESS", "1")
            .env("ALACOD_REMOTE_PORT", port.to_string())
            .env("ALACOD_STATE_TRACE", &trace)
            .env("ALACOD_EXIT_AT_FRAME", "1200")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("le jeu créé se lance"),
    );

    // Attend une frame jouée (échéance totale de 60 s), puis lit l'état.
    let ready_deadline = Instant::now() + Duration::from_secs(60);
    let state: serde_json::Value = loop {
        if let Some(status) = game_proc.0.try_wait().unwrap() {
            panic!("le jeu s'est arrêté trop tôt : {status}");
        }
        assert!(
            Instant::now() < ready_deadline,
            "aucune frame jouée en 60 s"
        );
        let out = remote(port, &["state"], ready_deadline).unwrap();
        if out.status.success() {
            let state: serde_json::Value = serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|e| panic!("état illisible ({e}) : {}", text(&out.stdout)));
            if state["frame"].as_u64().unwrap_or(0) >= 300 {
                break state;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let query_deadline = Instant::now() + Duration::from_secs(30);
    let profiles = text(&remote(port, &["profile"], query_deadline).unwrap().stdout);

    assert_eq!(state["sandbox"]["profile"], "arene");
    assert_eq!(state["editor"], true);
    assert_eq!(state["online"], false);
    assert_eq!(state["check_distance"], 0);
    assert_eq!(state["game"], "demo");
    assert_eq!(state["map"], "maps/arene_vide.ldtk");
    assert_eq!(state["wave"]["phase"], "NotStarted");
    assert_eq!(state["wave"]["number"], 0);
    assert!(profiles.contains("arene"), "{profiles}");
    // Un seul joueur par défaut, posé sur le `PlayerSpawn` de l'arène, avec l'arme du personnage.
    assert_eq!(
        state["players"].as_array().unwrap().len(),
        1,
        "{}",
        state["players"]
    );
    let player = &state["players"][0];
    assert_eq!(
        (player["x"].as_f64(), player["y"].as_f64()),
        (Some(424.0), Some(696.0))
    );
    assert!(player["weapon"]["name"].is_string(), "{player}");
    // L'arène est vide : le profil `arene` ne pose aucun ennemi (ni la carte, qui n'a que des `PlayerSpawn`).
    assert_eq!(
        state["enemies"].as_array().unwrap().len(),
        0,
        "{}",
        state["enemies"]
    );
    // ... et la cible se fait apparaître à la demande, 60 px devant le joueur.
    let spawned = remote(
        port,
        &["spawn", "target", "--ahead"],
        Instant::now() + Duration::from_secs(30),
    )
    .unwrap();
    assert!(
        spawned.status.success(),
        "{}{}",
        text(&spawned.stdout),
        text(&spawned.stderr)
    );
    // Le réglage du profil `arene` (`currency: 1000`) : `alacod/state` n'expose pas le solde,
    // `give --currency 0` ne change rien et renvoie le solde.
    let given = remote(port, &["give", "--currency", "0"], query_deadline).unwrap();
    assert!(
        given.status.success(),
        "{}{}",
        text(&given.stdout),
        text(&given.stderr)
    );
    let given: serde_json::Value = serde_json::from_slice(&given.stdout)
        .unwrap_or_else(|e| panic!("réponse de give illisible ({e})"));
    assert_eq!(given["currency"], 1000, "{given}");

    // Le jeu quitte seul à la frame demandée : code 0 et trace écrite (échéance de 120 s).
    let exit_deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = game_proc.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < exit_deadline,
            "le jeu ne s'est pas arrêté à la frame 1200"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(status.success(), "{status}");
    assert!(trace.exists());
}

/// `alacod new demo` puis `alacod build --web` **sans retouche** au gabarit : wasm (`wasm32-unknown-unknown`),
/// glue JS, assets copiés et page `index.html` sous `<out>/builds/<version>/demo/`, la version dans `APP_VERSION`
/// (le build refuse un wasm qui ne cherche pas ses assets là), puis le serveur local sert le `.wasm` avec son type
/// MIME. Aucun navigateur : l'ouverture dans Chrome est la recette humaine (`docs/conventions.md` § 108).
#[test]
#[ignore = "compile un jeu créé hors de l'engine en wasm32 (≈ 20 min à froid) : make test_alacod_web"]
fn new_game_builds_for_the_web_without_any_added_code() {
    use std::io::{Read, Write};

    let tmp = Tmp::new("web-e2e");
    let out = new_game(&tmp, "demo", &[]);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let game = tmp.0.join("demo");
    let site = tmp.0.join("site");

    let mut cmd = alacod();
    cmd.current_dir(&game)
        .env("CARGO_TARGET_DIR", game_target_dir(&game))
        .args(["build", "--web", "--version", "webtest1", "--out"])
        .arg(&site);
    let built = run(cmd);
    assert!(
        built.status.success(),
        "{}{}",
        text(&built.stdout),
        text(&built.stderr)
    );
    let summary = text(&built.stdout);
    assert!(
        summary.starts_with("web : demo webtest1 (dev)"),
        "{summary}"
    );

    let dir = site.join("builds/webtest1/demo");
    let wasm = std::fs::read(dir.join("wasm_bg.wasm")).unwrap();
    assert_eq!(&wasm[..4], b"\0asm");
    // `wasm-bindgen --target web` exporte l'initialiseur par défaut (`export { initSync, __wbg_init as default }`).
    assert!(std::fs::read_to_string(dir.join("wasm.js"))
        .unwrap()
        .contains("as default"));
    let assets = dir.join("assets");
    assert_eq!(
        std::fs::read(assets.join("game.ron")).unwrap(),
        std::fs::read(game.join("assets/game.ron")).unwrap()
    );
    assert!(assets
        .join("sprites/characters/player/Body/Body.png")
        .is_file());
    let index = std::fs::read_to_string(site.join("index.html")).unwrap();
    assert!(index.contains("./builds/webtest1/demo/wasm.js"), "{index}");
    let info: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("build.json")).unwrap()).unwrap();
    assert_eq!(info["buildId"], "webtest1");
    assert_eq!(info["assets"], "/builds/webtest1/demo/assets");

    // Le serveur local sert le wasm avec le bon type MIME, octet pour octet.
    let server = content::web_build::Server::bind(&site, 0).unwrap();
    let port = server.port();
    std::thread::spawn(move || server.run());
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "GET /builds/webtest1/demo/wasm_bg.wasm HTTP/1.1\r\nHost: x\r\n\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]);
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert!(head.contains("Content-Type: application/wasm"), "{head}");
    assert_eq!(&raw[split + 4..], &wasm[..]);
}
