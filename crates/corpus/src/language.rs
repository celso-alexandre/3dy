use std::path::{Path, PathBuf};

const PORTUGUESE: &str = "
    mesa mesas cor cores peca pecas purga purgas arquivo arquivos impressora impressoras imprimir fatiar fatiador
    ajuste ajustes lugar lugares nome nomes pintura pinturas pintar camada camadas placa placas objeto objetos
    tamanho largura altura salvar abrir fechar erro erros aviso avisos filamento filamentos suporte suportes
    parede paredes preenchimento configuracao configuracoes perfil perfis maquina maquinas bico chave chaves
    copia copias quantidade usuario tabela linha linhas coluna colunas vazio vazia montar conferir nao voce
";

const WORD_LIST: &str = "language.rs";

const FOREIGN: &str = "MESA_SHADER_CACHE_DIR";

fn plain(letter: char) -> char {
    match letter {
        'á' | 'à' | 'â' | 'ã' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'ô' | 'õ' => 'o',
        'ú' | 'ü' => 'u',
        'ç' => 'c',
        other => other,
    }
}

pub fn words(text: &str) -> Vec<String> {
    let letters: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (position, letter) in letters.iter().enumerate() {
        let before = position.checked_sub(1).map(|before| letters[before]);
        let after = letters.get(position + 1);
        let starts = letter.is_uppercase()
            && (before.is_some_and(char::is_lowercase) || before.is_some_and(char::is_uppercase) && after.is_some_and(|after| after.is_lowercase()));
        if (!letter.is_alphabetic() || starts) && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if letter.is_alphabetic() {
            word.extend(letter.to_lowercase().map(plain));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn portuguese(text: &str) -> Vec<String> {
    words(text).into_iter().filter(|word| PORTUGUESE.split_whitespace().any(|known| known == word)).collect()
}

fn without_values(text: &str) -> String {
    let mut inside = false;
    let mut keys = String::new();
    for line in text.lines() {
        let quotes = line.matches("\"\"\"").count() + line.matches("\'\'\'").count();
        if !inside {
            keys.push_str(line.split_once('=').map_or(line, |(key, _)| key));
        }
        keys.push('\n');
        inside ^= quotes % 2 == 1;
    }
    keys
}

pub fn check(folder: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let mut waiting: Vec<PathBuf> = vec![folder.to_path_buf()];
    while let Some(folder) = waiting.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            for word in portuguese(&name) {
                problems.push(format!("{}: file name contains \"{word}\"", path.display()));
            }
            if path.is_dir() {
                if name != "target" {
                    waiting.push(path);
                }
                continue;
            }
            let checked = path.extension().is_some_and(|extension| ["rs", "toml", "json", "txt", "sh", "md"].iter().any(|known| extension == *known));
            if !checked || name == WORD_LIST {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let for_people = path.parent().is_some_and(|folder| folder.ends_with("text")) && path.extension().is_some_and(|extension| extension == "toml");
            let text = if for_people { without_values(&text) } else { text };
            let found: Vec<(usize, Vec<String>)> = text.lines().enumerate().map(|(number, line)| (number + 1, portuguese(&line.replace(FOREIGN, "")))).filter(|(_, words)| !words.is_empty()).collect();
            if let Some((number, words)) = found.first() {
                problems.push(format!("{}:{number}: {} ({} lines in this file)", path.display(), words.join(", "), found.len()));
            }
        }
    }
    problems.sort();
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_inside_identifiers() {
        assert_eq!(words("PlateCor cor_da_peça HTTPNome"), ["plate", "cor", "cor", "da", "peca", "http", "nome"]);
        assert!(portuguese("core color ColorId corner scores nomenclature coarse").is_empty());
        assert_eq!(portuguese("MesaId numero_CORES \"purga\""), ["mesa", "cores", "purga"]);
    }

    #[test]
    fn only_values_of_text_files_may_be_portuguese() {
        let text = "[plate]\ntoo_many = \"A mesa usa {used} cores\"\nlong = \"\"\"\nmesa = cor\n\"\"\"\npeca = \"piece\"";
        assert_eq!(portuguese(&without_values(text)), ["peca"]);
    }

    #[test]
    fn code_is_english() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let problems = check(&folder);
        assert!(problems.is_empty(), "Portuguese is allowed only in the values of crates/*/text/*.toml:\n{}", problems.join("\n"));
    }
}
