use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, BodyType, FormFieldType, HttpMethod,
};

use super::{BrunoFile, import, import_bruno_dir, import_bruno_files};
use crate::import::{FormatRegistry, import_collection};

fn file(relative_path: &str, content: &str) -> BrunoFile {
    BrunoFile {
        relative_path: relative_path.to_owned(),
        content: content.to_owned(),
    }
}

#[test]
fn classic_bru_inheritance_sorting_and_multipart() {
    let files = vec![
        file(
            "bruno.json",
            r#"{"version":"1","name":"StownApi","type":"collection","ignore":["node_modules",".git","ignored_dir"]}"#,
        ),
        file(
            "collection.bru",
            "auth {\r\n  mode: bearer\r\n}\r\nauth:bearer {\r\n  token: {{coll_token}}\r\n}\r\nheaders {\r\n  Accept: application/json\r\n  X-Global: yes\r\n}\r\nscript:pre-request {\r\n  bru.setVar('a', 1);\r\n}\r\n",
        ),
        file(
            "Recepciones/folder.bru",
            "meta {\n  name: Recepciones API\n  seq: 2\n}\n\nauth {\n  mode: basic\n}\n\nauth:basic {\n  username: admin\n  password: {{pass}}\n}\n\nheaders {\n  X-Folder: rec\n}\n",
        ),
        file(
            "Recepciones/crear.bru",
            "meta {\n  name: Crear Recepción\n  type: http\n  seq: 2\n}\n\npost {\n  url: {{baseUrl}}/recepciones/:id?keep=1\n  body: json\n  auth: inherit\n}\n\nparams:query {\n  activo: SI\n  ~recep: NO\n}\n\nparams:path {\n  id: 42\n}\n\nheaders {\n  Accept: application/vnd.api+json\n  ~X-Disabled: off\n}\n\nbody:json {\n  {\n    \"nested\": {\n      \"ok\": true\n    }\n  }\n}\n\ntests {\n  test('200', () => {\n    expect(res.getStatus()).to.equal(200);\n  });\n}\n",
        ),
        file(
            "Recepciones/subir-foto.bru",
            "meta {\n  name: Subir Evidencia\n  type: http\n  seq: 1\n}\n\npost {\n  url: {{baseUrl}}/evidencia\n  body: multipartForm\n  auth: none\n}\n\nbody:multipart-form {\n  evidencia: @file(D:\\Imágenes\\foto.jpg) @contentType(image/jpeg)\n  relativo: @file(Assets/foto.png)\n  payload: '''\n    {\n      \"nota\": \"{{nota}}\"\n    }\n  '''\n  ~omitido: valor\n}\n",
        ),
        file(
            "ImplicitFolder/ping.bru",
            "meta {\n  name: Ping\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{baseUrl}}/ping\n  body: none\n  auth: inherit\n}\n",
        ),
        file(
            "ignored_dir/skip.bru",
            "meta {\n  name: ShouldSkip\n}\nget {\n  url: https://skip.test\n}\n",
        ),
        file("Assets/foto-evidencia.png", "not-a-bru-file"),
        file("archivos/no-es-excel.txt", "plain text"),
    ];

    let outcome = import_bruno_files(&files).expect("classic Bruno tree imports");
    let col = &outcome.collections[0];
    assert_eq!(col.collection.name, "StownApi");
    assert_eq!(col.groups.len(), 2);
    assert_eq!(col.groups[0].name, "Recepciones API");
    assert_eq!(col.groups[1].name, "ImplicitFolder");

    let rec = &col.groups[0];
    let upload = &rec.requests[0];
    assert_eq!(upload.name, "Subir Evidencia");
    assert_eq!(upload.auth_type, AuthType::None);
    assert_eq!(upload.body_type, BodyType::FormData);
    assert_eq!(upload.form_data_fields.len(), 4);
    assert_eq!(upload.form_data_fields[0].field_type, FormFieldType::File);
    assert_eq!(
        upload.form_data_fields[0].file_name.as_deref(),
        Some(r"D:\Imágenes\foto.jpg")
    );
    assert_eq!(
        upload.form_data_fields[0].mime_type.as_deref(),
        Some("image/jpeg")
    );
    assert_eq!(
        upload.form_data_fields[1].file_name.as_deref(),
        Some("Assets/foto.png")
    );
    assert!(
        upload.form_data_fields[2]
            .value
            .contains("\"nota\": \"{{nota}}\"")
    );
    assert!(!upload.form_data_fields[3].enabled);

    let create = &rec.requests[1];
    assert_eq!(create.name, "Crear Recepción");
    assert_eq!(create.url, "{{baseUrl}}/recepciones/42");
    assert_eq!(create.params.len(), 2);
    assert!(create.params[0].enabled && !create.params[1].enabled);
    assert_eq!(create.auth_type, AuthType::Basic);
    assert_eq!(create.basic_user, "admin");
    assert_eq!(create.basic_pass, "{{pass}}");
    assert_eq!(
        create
            .headers
            .iter()
            .find(|h| h.key == "Accept")
            .map(|h| h.value.as_str()),
        Some("application/vnd.api+json")
    );
    assert!(create.headers.iter().any(|h| h.key == "X-Global"));
    assert!(create.headers.iter().any(|h| h.key == "X-Folder"));
    assert!(
        create
            .headers
            .iter()
            .any(|h| h.key == "X-Disabled" && !h.enabled)
    );
    assert_eq!(create.body_type, BodyType::Json);

    let ping = &col.groups[1].requests[0];
    assert_eq!(ping.auth_type, AuthType::Bearer);
    assert_eq!(ping.bearer_token, "{{coll_token}}");
    assert!(outcome.warnings.iter().any(|w| w.contains("JavaScript")));
}

#[test]
fn classic_bru_environments_annotations_and_secrets() {
    let files = vec![
        file("bruno.json", r#"{"version":"1","name":"EnvTest"}"#),
        file(
            "collection.bru",
            "vars:pre-request {\n  baseUrl: https://api.example.com\n  ~disabledVar: nope\n}\n",
        ),
        file(
            "environments/Producción.bru",
            "vars {\n  baseUrl: https://prod.example.com\n  @number\n  timeout: 3000\n  emptyKey: \n  ~commentedOut: skip\n}\n\nvars:secret [\n  apiPassword\n  clientSecret\n]\n",
        ),
    ];

    let outcome = import_bruno_files(&files).expect("env tree imports");
    assert_eq!(outcome.environments.len(), 2);

    let coll_env = outcome
        .environments
        .iter()
        .find(|e| e.name == "EnvTest")
        .expect("collection env");
    assert_eq!(
        coll_env.variables.get("baseUrl").map(String::as_str),
        Some("https://api.example.com")
    );
    assert!(!coll_env.variables.contains_key("disabledVar"));

    let prod_env = outcome
        .environments
        .iter()
        .find(|e| e.name == "Producción")
        .expect("Producción env");
    assert_eq!(
        prod_env.variables.get("timeout").map(String::as_str),
        Some("3000")
    );
    assert_eq!(
        prod_env.variables.get("emptyKey").map(String::as_str),
        Some("")
    );
    assert!(!prod_env.variables.contains_key("commentedOut"));
    assert_eq!(
        prod_env.variables.get("apiPassword").map(String::as_str),
        Some("")
    );
    assert_eq!(
        prod_env.variables.get("clientSecret").map(String::as_str),
        Some("")
    );
    assert!(outcome.warnings.iter().any(|w| w.contains("apiPassword")));
}

#[test]
fn classic_bru_all_body_and_auth_variants() {
    let files = vec![
        file("bruno.json", r#"{"version":"1","name":"Variants"}"#),
        file(
            "gql.bru",
            "meta {\n  name: GQL\n  seq: 1\n}\npost {\n  url: https://x.io/gql\n  body: graphql\n  auth: apikey\n}\nauth:apikey {\n  key: X-Key\n  value: abc\n  placement: query\n}\nbody:graphql {\n  query { me { id } }\n}\nbody:graphql:vars {\n  {\"id\": 1}\n}\n",
        ),
        file(
            "form.bru",
            "meta {\n  name: Form\n  seq: 2\n}\nput {\n  url: https://x.io/form\n  body: formUrlEncoded\n  auth: oauth2\n}\nbody:form-urlencoded {\n  a: 1\n  ~b: 2\n}\n",
        ),
        file(
            "bin.bru",
            "meta {\n  name: Bin\n  seq: 3\n}\npatch {\n  url: https://x.io/bin\n  body: file\n  auth: none\n}\nbody:file {\n  file: @file(a.bin)\n}\n",
        ),
        file(
            "xml.bru",
            "meta {\n  name: Xml\n  seq: 4\n}\ndelete {\n  url: https://x.io/xml\n  body: xml\n  auth: none\n}\nbody:xml {\n  <root/>\n}\n",
        ),
    ];

    let outcome = import_bruno_files(&files).expect("variants import");
    let reqs = &outcome.collections[0].requests;
    assert_eq!(reqs.len(), 4);

    assert_eq!(reqs[0].body_type, BodyType::GraphQL);
    assert_eq!(reqs[0].body, "query { me { id } }");
    assert_eq!(reqs[0].graphql_variables, "{\"id\": 1}");
    assert_eq!(reqs[0].auth_type, AuthType::ApiKey);
    assert_eq!(reqs[0].api_key_name, "X-Key");
    assert_eq!(reqs[0].api_key_value, "abc");
    assert_eq!(reqs[0].api_key_location, ApiKeyLocation::Query);

    assert_eq!(reqs[1].method, HttpMethod::Put);
    assert_eq!(reqs[1].body_type, BodyType::FormData);
    assert_eq!(reqs[1].form_data_fields.len(), 2);
    assert!(!reqs[1].form_data_fields[1].enabled);
    assert_eq!(reqs[1].auth_type, AuthType::None);

    assert_eq!(reqs[2].method, HttpMethod::Patch);
    assert_eq!(reqs[2].body_type, BodyType::None);

    assert_eq!(reqs[3].method, HttpMethod::Delete);
    assert_eq!(reqs[3].body_type, BodyType::Text);
    assert_eq!(reqs[3].body, "<root/>");

    assert!(outcome.warnings.iter().any(|w| w.contains("oauth2 auth")));
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("binary file body"))
    );
}

#[test]
fn opencollection_yaml_with_stray_tab_and_examples() {
    let files = vec![
        file(
            "opencollection.yml",
            "opencollection: 1.0.0\ninfo:\n  name: ContpaqiComercial-API\nrequest:\n  auth:\n    type: bearer\n    token: '{{jwt}}'\n  headers:\n    - name: X-App\n      value: rustman\n  variables:\n    - name: host\n      value: https://contpaqi.local\nextensions:\n  bruno:\n    ignore:\n      - node_modules\n      - .git\n",
        ),
        file(
            "environments/StownApi.yml",
            "name: StownApi\nvariables:\n  - name: baseUrl\n    value: http://localhost:5000\n  - name: port\n    value: 5000\n",
        ),
        file(
            "DocumentosComercial/folder.yml",
            "info:\n  name: Documentos Comercial\n  type: folder\n  seq: 1\nrequest:\n  auth: inherit\n",
        ),
        // Stray literal tab inside unquoted scalar value (observed in real D:\Bruno)
        file(
            "DocumentosComercial/GET--api-documentos-comercial-empresas.yml",
            "info:\n  name: GET\t/api/documentos-comercial/empresas\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: '{{baseUrl}}/api/empresas/:id'\n  auth: inherit\n  params:\n    - name: id\n      value: '99'\n      type: path\n    - name: active\n      value: 'true'\n      type: query\n    - name: skipMe\n      value: '1'\n      type: query\n      disabled: true\n  headers:\n    - name: Accept\n      value: application/json\n  body:\n    type: json\n    data: '{\"ok\":true}'\nexamples:\n  - name: 200 OK\n    response:\n      status: 200\n",
        ),
    ];

    let outcome = import_bruno_files(&files).expect("OpenCollection YAML imports");
    assert!(
        outcome.warnings.is_empty(),
        "warnings: {:?}",
        outcome.warnings
    );
    assert_eq!(outcome.collections.len(), 1);
    let col = &outcome.collections[0];
    assert_eq!(col.collection.name, "ContpaqiComercial-API");
    assert_eq!(col.groups.len(), 1);
    let folder = &col.groups[0];
    assert_eq!(folder.name, "Documentos Comercial");
    assert_eq!(folder.requests.len(), 1);

    let req = &folder.requests[0];
    assert_eq!(req.method, HttpMethod::Get);
    assert_eq!(req.url, "{{baseUrl}}/api/empresas/99");
    assert_eq!(req.auth_type, AuthType::Bearer);
    assert_eq!(req.bearer_token, "{{jwt}}");
    assert_eq!(req.params.len(), 2);
    assert!(req.params[0].enabled);
    assert!(!req.params[1].enabled);
    assert!(req.headers.iter().any(|h| h.key == "X-App"));
    assert!(req.headers.iter().any(|h| h.key == "Accept"));
    assert_eq!(req.body_type, BodyType::Json);
    assert_eq!(req.body, "{\"ok\":true}");

    // Collection vars + StownApi env
    assert_eq!(outcome.environments.len(), 2);
}

#[test]
fn single_file_registry_imports_bruno_json_and_standalone_bru() {
    let bruno_json = r#"{
        "name": "Exported Bruno",
        "version": "1",
        "brunoConfig": { "version": "1", "name": "Exported Bruno", "type": "collection" },
        "root": {
            "request": {
                "auth": { "mode": "bearer", "bearer": { "token": "{{tok}}" } },
                "headers": [{ "name": "X-Root", "value": "1", "enabled": true }]
            }
        },
        "items": [
            {
                "type": "folder",
                "name": "Users",
                "seq": 1,
                "items": [
                    {
                        "type": "http",
                        "name": "List Users",
                        "seq": 1,
                        "request": {
                            "method": "GET",
                            "url": "{{base}}/users",
                            "auth": { "mode": "inherit" },
                            "headers": [],
                            "params": [{ "name": "page", "value": "1", "type": "query", "enabled": true }]
                        }
                    }
                ]
            }
        ],
        "environments": [
            {
                "name": "Dev",
                "variables": [
                    { "name": "base", "value": "https://dev.local", "enabled": true, "secret": false },
                    { "name": "tok", "value": "", "enabled": true, "secret": true }
                ]
            }
        ]
    }"#;

    let (fmt, outcome) = FormatRegistry::standard()
        .import_with_format(bruno_json)
        .expect("Bruno JSON auto-detected");
    assert_eq!(fmt, "Bruno collection");
    assert_eq!(outcome.collections[0].collection.name, "Exported Bruno");
    assert_eq!(outcome.collections[0].groups.len(), 1);
    let list_users = &outcome.collections[0].groups[0].requests[0];
    assert_eq!(list_users.auth_type, AuthType::Bearer);
    assert_eq!(list_users.bearer_token, "{{tok}}");
    assert_eq!(outcome.environments.len(), 1);
    assert!(outcome.warnings.iter().any(|w| w.contains("tok")));

    let standalone_bru = "\u{feff}meta {\n  name: Health Check\n  type: http\n  seq: 1\n}\n\nget {\n  url: https://example.com/health\n  body: none\n  auth: none\n}\n";
    let (fmt2, outcome2) = FormatRegistry::standard()
        .import_with_format(standalone_bru)
        .expect("standalone .bru auto-detected");
    assert_eq!(fmt2, "Bruno collection");
    assert_eq!(outcome2.collections[0].requests.len(), 1);
    assert_eq!(outcome2.collections[0].requests[0].name, "Health Check");
    assert_eq!(
        outcome2.collections[0].requests[0].url,
        "https://example.com/health"
    );

    assert!(import_collection(bruno_json).is_ok());
    assert!(import(standalone_bru).is_ok());
}

#[test]
fn import_bruno_dir_reads_tree_and_ignores_assets() {
    let base = std::env::temp_dir().join(format!("rustman-bruno-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(base.join("Catálogos")).unwrap();
    std::fs::create_dir_all(base.join("environments")).unwrap();
    std::fs::create_dir_all(base.join("Assets")).unwrap();
    std::fs::create_dir_all(base.join(".git")).unwrap();

    std::fs::write(
        base.join("bruno.json"),
        r#"{"version":"1","name":"DiskTest","ignore":[".git","node_modules"]}"#,
    )
    .unwrap();
    std::fs::write(
        base.join("Catálogos/Creación.bru"),
        "meta {\n  name: Creación\n  type: http\n  seq: 1\n}\npost {\n  url: https://api.test/cat\n  body: none\n  auth: none\n}\n",
    )
    .unwrap();
    std::fs::write(
        base.join("environments/Producción.bru"),
        "vars {\n  host: https://prod.test\n}\n",
    )
    .unwrap();
    // Binary/non-collection assets that must be ignored
    std::fs::write(base.join("Assets/logo.png"), [0x89, 0x50, 0x4E, 0x47]).unwrap();
    std::fs::write(base.join("LEEME.txt"), "readme").unwrap();
    std::fs::write(
        base.join(".git/config.bru"),
        "meta {\n  name: Bad\n}\nget {\n  url: x\n}\n",
    )
    .unwrap();

    let outcome = import_bruno_dir(&base).expect("dir imports");
    let _ = std::fs::remove_dir_all(&base);

    assert_eq!(outcome.collections[0].collection.name, "DiskTest");
    assert_eq!(outcome.collections[0].groups.len(), 1);
    assert_eq!(outcome.collections[0].groups[0].name, "Catálogos");
    assert_eq!(
        outcome.collections[0].groups[0].requests[0].name,
        "Creación"
    );
    assert_eq!(outcome.environments.len(), 1);
    assert_eq!(outcome.environments[0].name, "Producción");
}

#[test]
fn import_bruno_dir_rejects_non_directory() {
    let missing = std::env::temp_dir().join("rustman-does-not-exist-bruno-dir");
    let err = import_bruno_dir(&missing).unwrap_err();
    assert!(err.contains("Not a directory"), "{err}");
}
