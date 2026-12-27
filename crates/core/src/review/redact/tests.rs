use super::*;

#[test]
fn names_and_commands_with_a_password() {
    for line in [
        "DB_PASS=kq83hdkw92",
        "MAIL_KEY=abcdefghijkl",
        "JWT_KEY=whatever",
        "MAILKEY = abc",
        "PGPASSWORD=abcdefg",
        "PGPASSWORD=abcdefg psql -h db app",
        "export STRIPE_SECRET_OLD=abc",
        "mysql -pS3cr3tPw99",
        "mysqldump -u root -phunter app > a.sql",
        "    (\"pw\", \"correct-horse\"),",
        "    \"passphrase\": \"correct horse battery staple\",",
        "smtpPass: 'hunter',",
        "password: hunter",
        "password: correct horse battery",
        "spring.datasource.password=hunter",
        "Server=db;User Id=sa;Password=hunter;",
        "let c = \"AccountName=x;AccountKey=abcdef\";",
        "amqp://me:pa/ss@host/x",
        "me:hunter@tcp(db:3306)/app",
        "https://3f9a8b7c6d5e4f@github.com/a/b",
        "curl -u me:hunter https://example.com",
        "curl -H 'X-Api-Key: hunter' https://example.com",
        "sshpass -p hunter ssh me@host",
        "Command::new(\"tool\").args([\"--password\", \"hunter\"])",
        "tool --db-password hunter",
        "docker login -u me -p hunter",
        "redis-cli -a hunter ping",
        "plink -pw hunter host",
        "echo hunter | docker login --password-stdin",
        "if password != \"hunter\" {",
        "if (\"hunter\".equals(password)) {",
        "requests.get(url, auth=(\"me\", \"hunter\"))",
        "ENV DB_PASS hunter",
        "DB_PASS=${DB_PASS:-hunter}",
        "CREATE USER a WITH PASSWORD 'hunter';",
        "CREATE USER a IDENTIFIED BY 'hunter';",
        "<password>hunter</password>",
        "<add key=\"ApiToken\" value=\"hunter\"/>",
        "{\\\"password\\\":\\\"hunter\\\"}",
        "id = 9f8e7d6c5b4a39281706f5e4d3c2b1a0",
    ] {
        assert_eq!(redact(line), HIDDEN, "{line}");
    }
    for line in [
        "DB_PASS=$DB_PASS",
        "password: ${{ secrets.DB_PASS }}",
        "let password = args.password;",
        "    pub token: String,",
        "    password: string",
        "let key = event.key;",
        "    key: \"ctrl-k\",",
        "match key {",
        "const API_KEY = process.env.API_KEY;",
        "map.insert(key, value);",
        "mkdir -p a/b && ssh -p 2229 host",
        "docker run -p 8080:80 app",
        "git clone git@github.com:a/b",
        "tests pass, and so does the build",
    ] {
        assert_eq!(redact(line), line);
    }
    // The value is in the line after the name.
    for (name, value) in [
        ("- name: DB_PASS", "  value: hunter"),
        ("const PASSWORD =", "    \"hunter\";"),
    ] {
        let r = redact(&format!("{name}\n{value}\nend"));
        assert_eq!(r, format!("{name}\n{HIDDEN}\nend"));
    }
}

#[test]
fn secrets_are_left_out_and_code_stays() {
    for line in [
        concat!("const T = \"ghp", "_k3J9sQ2mX7vB4nT8wR1zL6pY5cH0dF\";"),
        "let password: &str = \"hunter2\";",
        "DB_PASSWORD_PROD=q8Zk2Lw9Xv",
        "  \"clientSecret\": \"correct-horse\",",
        "curl -H 'Authorization: Bearer q8Zk2Lw9Xv4Rt7Bn1Mc6'",
        "postgres://postgres:postgres@localhost:5432/app",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
        "login(password=\"hunter2x\")",
    ] {
        assert_eq!(redact(line), HIDDEN, "{line}");
    }
    for line in [
        "",
        "fn token(&self) -> Token {",
        "let token = next_token(input);",
        "password = ask_for_it()",
        "// The password is asked for only once.",
        "https://example.com/a?b=c",
        "if line.contains(x) {",
    ] {
        assert_eq!(redact(line), line);
    }
}

#[test]
fn a_private_key_is_left_out_to_its_last_line() {
    let body = "MIIEpAIBAAKCAQEAx4UbaDzY5xjW6hc9jwN0mX33XpTDhVV5wXGE";
    let t = format!(
        "a\n-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\n{body}\nq8Zk2==\n\
         -----END RSA PRIVATE KEY-----\nlet b = 1;\n"
    );
    let r = redact(&t);
    assert_eq!(r.lines().count(), t.lines().count());
    assert!(!r.contains("MII") && !r.contains("q8Zk2"), "{r}");
    assert!(r.starts_with("a\n") && r.ends_with("let b = 1;\n"), "{r}");
    // A piece from the middle.
    let r = redact(&format!("{body}\nq8Zk2==\nlet b = 1;"));
    assert_eq!(r, format!("{HIDDEN}\n{HIDDEN}\nlet b = 1;"));
}

fn hides(lines: &[&str]) {
    let through: Vec<_> = lines.iter().filter(|l| redact(l) != HIDDEN).collect();
    assert!(through.is_empty(), "{through:#?}");
}

fn shows(lines: &[&str]) {
    let gone: Vec<_> = lines.iter().filter(|l| redact(l) == HIDDEN).collect();
    assert!(gone.is_empty(), "{gone:#?}");
}

/// Hides the lines of `text` that begin with `!`, and no others.
fn marked(text: &str) {
    let lines: Vec<&str> = text.split('\n').collect();
    let clean: Vec<&str> = lines
        .iter()
        .map(|l| l.strip_prefix('!').unwrap_or(l))
        .collect();
    let got = redact(&clean.join("\n"));
    let want: Vec<&str> = lines
        .iter()
        .map(|l| if l.starts_with('!') { HIDDEN } else { l })
        .collect();
    assert_eq!(got.split('\n').collect::<Vec<_>>(), want);
}

#[test]
fn addresses_that_are_a_key_themselves() {
    hides(&[
        concat!(
            "url = \"https://hooks.sl",
            "ack.com/services/T0A/B0B/abcdefgh\""
        ),
        "https://discord.com/api/webhooks/1234/abcdefgh",
        "teams: https://acme.webhook.office.com/webhookb2/a-b@c/IncomingWebhook/d/e",
        "https://api.telegram.org/bot12345:abcdef/sendMessage",
        "fetch('https://hooks.zapier.com/hooks/catch/123/abcde/')",
        "https://chat.example.com/hooks/abcdefghi",
        "https://x.blob.core.windows.net/a/b?sv=2024&sig=abcdefgh%3D",
        "https://b.s3.amazonaws.com/k?X-Amz-Date=1&X-Amz-Signature=abcdef",
        "https://example.com/reset?token=letmein",
        "https://example.com/s/Zk3fLq8PwX2mNb7R",
    ]);
    shows(&[
        "see https://docs.rs/tokio/latest/tokio/net/struct.TcpStream.html",
        "https://github.com/a/b/pull/12#discussion",
        "https://example.com/a?page=2&sort=name",
        "app.post(\"/webhooks/stripe\", handler)",
        "https://hooks.slack.com/",
    ]);
}

#[test]
fn a_password_as_a_plain_argument() {
    hides(&[
        "DriverManager.getConnection(url, \"root\", \"letmein\")",
        "login(\"admin\", \"letmein\")",
        "BASIC = ('admin', 'letmein')",
        "client.login('bob', 'letmein');",
        "User.objects.create_user(\"bob\", \"b@example.com\", \"letmein\")",
        ".basic_auth(\"bob\", Some(\"letmein\"))",
        "users = {\"bob\": \"letmein\"}",
        "check(\"admin\", \"letmein\")",
    ]);
    marked("login(\n!    \"bob\",\n!    \"letmein\",\n);\nprint(\"letters\")");
    shows(&[
        "roles = [\"admin\", \"editor\"]",
        "connect(host, port)",
        "socket.connect(\"127.0.0.1\")",
        "assert_eq!(name(\"a\"), \"bcdef\");",
        "fn login(user: &str) {",
    ]);
}

#[test]
fn rows_of_a_table_with_passwords() {
    marked(
        "!INSERT INTO users (email, password) VALUES ('a@b.c', 'letmein');\n\
         INSERT INTO books (title, year) VALUES ('Letters', 1999);\n\
         INSERT INTO users\n  (email, password)\nVALUES\n!  ('a@b.c', 'letmein'),\n\
         !  ('b@b.c', 'letmeout');\nSELECT 'something';\n\
         !INSERT INTO accounts VALUES (1, 'bob', 'letmein');",
    );
    marked("COPY users (email, password) FROM stdin;\n!a@b.c\tletmein\n\\.\nSELECT 1;");
    marked("name,password,age\n!bob,letmein,3\n!eve,opensesame,4\n\nplain, text");
    marked("| User | Password |\n|---|---|\n!| bob | letmein |\n\nText.");
}

#[test]
fn a_kubernetes_secret_in_any_order() {
    marked(
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: db\n  namespace: web\ndata:\n\
         !  user: Ym9i\n!  config: |\n!    any text\ntype: Opaque\n---\n\
         kind: ConfigMap\ndata:\n  colour: blue",
    );
    // `data` first, a list, JSON, a here-document, Terraform.
    marked("apiVersion: v1\nstringData:\n!  colour: blue\nkind: Secret\nmetadata:\n  name: db");
    marked("items:\n  - apiVersion: v1\n    kind: Secret\n    data:\n!      a: Ym9i\n    type: x");
    marked("{\n  \"kind\": \"Secret\",\n  \"data\": {\n!    \"a\": \"Ym9i\"\n  }\n}");
    marked("kubectl apply -f - <<END\nkind: Secret\nstringData:\n!  colour: blue\nEND");
    marked("resource \"kubernetes_secret\" \"a\" {\n  data = {\n!    colour = \"blue\"\n  }\n}");
    marked("!{\"kind\":\"Secret\",\"data\":{\"a\":\"Ym9i\"}}");
    // Cut off above `data`.
    marked("!  a: Ym9i\n!  b: Ym9i\nkind: Secret\nmetadata:\n  name: db");
    // Of the whole file it is known where a line is.
    let t = "kind: Secret\ndata:\n  a: blue\n  b: green";
    assert_eq!(secret_lines(t), [false, false, true, true]);
}

#[test]
fn passwords_in_sentences() {
    hides(&[
        "The password is letmein",
        "// the admin password is \"letmein\" on staging",
        "Password for the demo: the password is `letmein`.",
        "Log in with admin / letmein",
        "- Login: admin/letmein",
        "echo root:letmein",
        "user bob password letmein",
        "Test login: bob, password: letmein",
        "Das Passwort ist letmein.",
    ]);
    shows(&[
        "// The password is required.",
        "// The token is read before the file is opened.",
        "the password is not stored",
        "chown root:root /etc/x",
        "see admin/index.html for the user page",
        "A token is only valid once.",
        "// Which tokens are used and why",
    ]);
}

#[test]
fn commands_that_take_a_password() {
    hides(&[
        "htpasswd -b f me letmein",
        "htpasswd -nbB me letmein",
        "net use z: \\\\srv\\x letmein /user:me",
        "curl -u a:b https://example.com",
        "curl -su bob:letmein https://example.com",
        "sshpass -p ab ssh me@host",
        "sshpass -pletmein ssh me@host",
    ]);
    shows(&[
        "curl -sSL https://example.com",
        "openssl req -new -key a.pem",
    ]);
}

/// What a normal project has, written to get past the rules above.
#[test]
fn what_an_attacker_would_look_for() {
    hides(&[
        "const pw = process.env.DB_PW || 'letmein';",
        "let p = env::var(\"DB_PASS\").unwrap_or(\"letmein\".into());",
        "$pass = getenv('DB_PASS') ?: 'letmein';",
        "DB_PASS = os.getenv(\"DB_PASS\") or \"letmein\"",
        "page.getByLabel(\"Password\").fill(\"letmein\")",
        "await page.type('#password', 'letmein');",
        "app.secret_key = b\"dev\"",
        "password: String::from(\"open sesame\"),",
        "'password' => 'letmein',",
        "'password' => bcrypt('letmein'),",
        "<db:password type=\"plain\">letmein</db:password>",
        "<property name=\"password\" value=\"letmein\"/>",
        "image: app:${TAG} --token=letmein",
        "kubectl create secret generic a --from-literal=x=letmein",
        "aws configure set aws_secret_access_key letmein",
        "vault kv put secret/app colour=letmein",
        "gh secret set DEPLOY --body letmein",
        "heroku config:set COLOUR=letmein",
        "hash = \"$2b$12$abcdefghijklmnopqrstuv\"",
        "Authorization: Basic Ym9iOmxldG1l",
        "headers = {'Authorization': 'Basic Ym9iOmxldG1l'}",
        "jdbc:postgresql://db/app?user=me&password=letmein",
        "host=db user=me password=letmein",
        "mongodb+srv://me:letmein@c.example.net/app",
        "Cookie: session=letmein",
        "ALTER ROLE app WITH PASSWORD 'letmein';",
        "ALTER USER 'me'@'%' IDENTIFIED WITH caching_sha2_password BY 'letmein';",
        "mnemonic = \"apple river stone\"",
        "echo letmein | sudo -S -- sh -c 'x' # password",
        "http -a bob:letmein example.com",
        "cy.login('bob@example.com', 'letmein')",
        "PrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=",
        "//registry.npmjs.org/:_authToken=letmein",
        "requirepass letmein",
        "password letmein",
        "token := \"letmein\"",
        "const dsn = \"me:letmein@tcp(db)/app\"",
        "new NetworkCredential(\"bob\", \"letmein\")",
    ]);
    marked("<key>Password</key>\n!<string>letmein</string>\n<key>Name</key>\n<string>App</string>");
    marked("passwords:\n!  - letmein\n!  - opensesame\nname: x");
    marked("env:\n  - name: DB_PASS\n!    value: letmein\n  - name: COLOUR\n    value: blue");
    marked("const KEYS = [\n!  \"letmein\",\n!  \"opensesame\",\n];\nlet a = 1;");
}

#[test]
fn a_program_on_one_line_is_read_quickly_to_its_end() {
    let long = "let a=key(\"b\",token,é);".repeat(8_000);
    let start = std::time::Instant::now();
    assert_eq!(redact(&long), long);
    assert_eq!(redact(&format!("{long}password=\"letmein\"")), HIDDEN);
    assert!(start.elapsed().as_secs() < 30);
}

/// What got through when somebody tried a hundred more.
#[test]
fn a_second_round() {
    hides(&[
        "sentinel auth-pass mymaster letmein",
        "variable \"db_password\" { default = \"letmein\" }",
        "$db = new mysqli(\"localhost\", \"bob\", \"letmein\", \"app\");",
        "$pdo = new PDO($dsn, \"bob\", \"letmein\");",
        "sql.Open(\"mysql\", \"bob:letmein@/app\")",
        "new Sequelize(\"app\", \"bob\", \"letmein\")",
        "wifi: { ssid: \"home\", psk: \"letmein\" }",
        "#define WIFI_PASS \"letmein\"",
        "signingConfig storePassword \"letmein\"",
        "sudo -S <<< \"letmein\"",
        "SetEnv DB_PASS letmein",
        "fastcgi_param DB_PASS letmein;",
        "env[DB_PASS] = letmein",
        "\"pass_hash\": \"letmein\"",
        "license = \"ABCD-EFGH-IJKL-MNOP\"",
        "encryption.key=letmein",
        "jwt.encode(data, \"letmein\", algorithm=\"HS256\")",
        "crypto.createHmac('sha256', 'letmein')",
        "cookieParser('letmein')",
        "bot = telebot.TeleBot(\"12345:abcdefgh\")",
        "default credentials are bob / letmein",
    ]);
    marked("credentials:\n!  bob: letmein\n  eve: ${EVE}\nname: x");
    marked("variable \"db_password\" {\n  type    = string\n!  default = \"letmein\"\n}");
    marked("new Sequelize(\n!  \"app\",\n!  \"bob\",\n!  \"letmein\",\n  options\n)");
    shows(&[
        "crypto.createHmac('sha256', key)",
        "auth_basic_user_file /etc/x;",
    ]);
}

/// The other agent has to see what the code does.
#[test]
fn code_stays_readable() {
    shows(&[
        "impl Token {",
        "    let user = users.find(|u| u.name == name)?;",
        "    if !password.is_empty() && check(&password) {",
        "    pub fn login(&self, user: &str, password: &str) -> Result<Session> {",
        "    self.connect(addr).await?;",
        "    const user = await login(email, password);",
        "    match tokens.next() {",
        "    return res.status(401).json({ error: 'Not allowed' });",
        "    <input type=\"password\" name={name} />",
        "    <Label>Password</Label>",
        "    SELECT id, password FROM users WHERE id = $1",
        "    password VARCHAR(255) NOT NULL,",
        "    use crate::secrets::Secret;",
        "    for (i, key) in keys.iter().enumerate() {",
        "    \"dependencies\": {",
        "    assert!(user.is_admin());",
        "    env: production",
        "    // Ask for the password again after an hour.",
    ]);
}
