use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use fs2::FileExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{AppPaths, Result, VisionError, sha256_hex};
use uuid::Uuid;

use crate::ocr::normalize_lang_code;
use crate::ocr::onnx_ppocr::{OnnxEngineStatus, OnnxPpOcrEngine};

/// Minimum valid size for a Tesseract `.traineddata` model file (guards against HTML error pages).
pub const MIN_TRAINEDDATA_BYTES: usize = 10_000;

/// Maximum allowed download size for a single `.traineddata` model (64 MiB).
pub const MAX_TRAINEDDATA_BYTES: usize = 64 * 1024 * 1024;

/// Maximum allowed download size for a single ONNX PP-OCR artifact (256 MiB).
pub const MAX_ONNX_MODEL_BYTES: usize = 256 * 1024 * 1024;

/// Maximum number of languages combined automatically in default/auto OCR mode
/// (prevents accuracy degradation and RAM bloat when many or all 124 languages are installed).
pub const MAX_AUTO_ACTIVE_LANGUAGES: usize = 3;

const ACTIVE_LANGUAGES_FILENAME: &str = "active_languages.json";

/// Pinned language model descriptor for integrity-verified atomic downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageModelSpec {
    pub code: String,
    pub display_name: String,
    pub filename: String,
    pub url: String,
    /// Pinned SHA-256 hex digest (downloads and pre-existing files MUST match verbatim).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Summary returned by `ensure_language` and `shellmind-vision lang`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageStatus {
    pub default_language: String,
    pub active: Vec<String>,
    pub installed: Vec<String>,
    pub downloaded: Vec<String>,
    pub catalog_total: usize,
    pub models_dir: String,
}

/// Complete allowlisted Tesseract `tessdata_fast` 4.1.0 catalog (124 ISO-639-2/script models),
/// every entry pinned to its verified SHA-256 checksum from tag `4.1.0`.
pub fn allowlisted_languages() -> Vec<LanguageModelSpec> {
    let base = "https://github.com/tesseract-ocr/tessdata_fast/raw/4.1.0";
    let entries: &[(&str, &str, &str)] = &[
        (
            "afr",
            "Afrikaans",
            "126d480bfae95be2a911ed4916465e27bde75fea2da631e21b96762e5f239646",
        ),
        (
            "amh",
            "Amharic",
            "3ec3311833a108e07d58a1152b00c0cf1848752e4f85769d46e8ca2b718a2ccc",
        ),
        (
            "ara",
            "Arabic",
            "e3206d3dc87fd50c24a0fb9f01838615911d25168f4e64415244b67d2bb3e729",
        ),
        (
            "asm",
            "Assamese",
            "299c7f6135ac72ca4820d4c39e3cf65b32b24127fc78c4938d11153adbb9fa77",
        ),
        (
            "aze",
            "Azerbaijani",
            "a365310848aecb739f19369cb3831d4660fcd9345d798e91a3042455f9ccc9f0",
        ),
        (
            "aze_cyrl",
            "Azerbaijani (Cyrillic)",
            "2e96ab67817819e14a3a2d6250261130457c8e78dde3077841ab391fe003551c",
        ),
        (
            "bel",
            "Belarusian",
            "9c6668a0b202f3dcfe074b64620d108e1902ca7498a40b5a11b4a3da6112d58f",
        ),
        (
            "ben",
            "Bengali",
            "31163084c279aaebd376216f0c3d5c17ad4b5fee8db49dae79c20000b5de5964",
        ),
        (
            "bod",
            "Tibetan",
            "1aab1db8dae337dfc8fa0f94a1c137c47e4c7857c3e6b30093ec726cef912a0b",
        ),
        (
            "bos",
            "Bosnian",
            "6cc8cc87cf1afbfa6a41febb725dbadb14bed96a46685906440a6eb8a7892f04",
        ),
        (
            "bre",
            "Breton",
            "db8b31f76b986d63b82dfff9e84e252bf5f7dc53d9128167aaab18b3ec96dd49",
        ),
        (
            "bul",
            "Bulgarian",
            "aebc9b0fcc8cfaf8a9f38a02bb7b85052bd850744696a2c11cf0081820e5b21e",
        ),
        (
            "cat",
            "Catalan",
            "250db73cd5b380d2798581295dc12f20d0828cdb335a65d833d12dfdbf57117d",
        ),
        (
            "ceb",
            "Cebuano",
            "346a39de801495c93ece6656d018d7d19d298af7db42d82ebae99dfe8ee14961",
        ),
        (
            "ces",
            "Czech",
            "934bcaf97ef3348413263331131c9fa7f55f30db333c711929c124fb635f7e1b",
        ),
        (
            "chi_sim",
            "Chinese (Simplified)",
            "a5fcb6f0db1e1d6d8522f39db4e848f05984669172e584e8d76b6b3141e1f730",
        ),
        (
            "chi_sim_vert",
            "Chinese (Simplified, Vertical)",
            "20590de84725bab69cde93bd6e8ed360a13cc5421a7e7364ddeb93e9af53d6da",
        ),
        (
            "chi_tra",
            "Chinese (Traditional)",
            "529c5b5797d64b126065cd55f2bb4c7fd7b15790798091b1ff259941a829330b",
        ),
        (
            "chi_tra_vert",
            "Chinese (Traditional, Vertical)",
            "1df02a4b210e5c217b783819538b63e9dfe6904e2b5e53b62664f1b9f7a989d0",
        ),
        (
            "chr",
            "Cherokee",
            "a4da60d844ebb9dbaeb8843a92290083c1fd275b167fc9c9686d790ccd311fab",
        ),
        (
            "cos",
            "Corsican",
            "018952d1b4b3d4fd6ee5ebbacf90603c9cef6221951359937c274fe1f190f8d3",
        ),
        (
            "cym",
            "Welsh",
            "7f6ee3374749645a7c92dfe773f5c3d6492194d371712ecfd775edc53c363fb4",
        ),
        (
            "dan",
            "Danish",
            "acb1fd074487a31d1294fcdfd7d7c673467ffd8aeacb2ccd61ebcbf04eb4e2fa",
        ),
        (
            "deu",
            "German",
            "19d219bbb6672c869d20a9636c6816a81eb9a71796cb93ebe0cb1530e2cdb22d",
        ),
        (
            "div",
            "Dhivehi",
            "06051412588963b34b663cc59a468dbf10753329f015ccd574ee711e8c6b84c3",
        ),
        (
            "dzo",
            "Dzongkha",
            "364d244fad3f8d4438c9f7ee7642b9b876a4620cf76c0115619b979d6bfef1fa",
        ),
        (
            "ell",
            "Greek",
            "4fba8a0b461038d51f1c20d043d4f2ac38c4e778f1b90830847f7bd8fa3ba726",
        ),
        (
            "eng",
            "English",
            "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2",
        ),
        (
            "enm",
            "English (Middle)",
            "d312ab5aafc9f99a78082c75e035b0873d2da6cb6d95cde03e219c1b26750034",
        ),
        (
            "epo",
            "Esperanto",
            "71181a6a07af3812aeedfa1aa993623424f4b8a6aac3e271b36ec11774e674d9",
        ),
        (
            "est",
            "Estonian",
            "515d4a773682b286369511e83fe412bcff16a92a886f99c761c1d760a7e30456",
        ),
        (
            "eus",
            "Basque",
            "40e7418296c355d9fd9ca843d115c51e740089e576e887443e61704823cd6624",
        ),
        (
            "fao",
            "Faroese",
            "0ed46203c283c952b7de0530d1c6e6ac9a25a79773fb89cadd149275ffea9a80",
        ),
        (
            "fas",
            "Persian",
            "db1c0a91208aff00d3cf1ed2c1d23f76419afd5f024688b4f71adc3f2ce4a505",
        ),
        (
            "fil",
            "Filipino",
            "2b17f68014ab44b88b5e2334ebcd0ce0090d9af7c6fbef6fab22e0bbd9a934dd",
        ),
        (
            "fin",
            "Finnish",
            "61a04cd62b507c3d9ae0e1cda399e6715ebf49dea9df47897c8acdcd3bd3e13c",
        ),
        (
            "fra",
            "French",
            "ced037562e8c80c13122dece28dd477d399af80911a28791a66a63ac1e3445ca",
        ),
        (
            "frk",
            "German (Fraktur)",
            "7cd1b541e9d3884b9546a7d292c4f349cdb45ff646b4b43166dfc5099a8ad1a1",
        ),
        (
            "frm",
            "French (Middle)",
            "3fe6eed7108136a85dbbf53baf23d9fb435afe1262323f5fba7711b6c6048728",
        ),
        (
            "fry",
            "Western Frisian",
            "7c9dbc47ef3848e33b623d1b927dd4d998ed39ff750fbc0f14aeb0f627b5da15",
        ),
        (
            "gla",
            "Scottish Gaelic",
            "cb7b206d9f56b601d1666683ea8a516c8bb9c04362dbb874fc9665b339b72adf",
        ),
        (
            "gle",
            "Irish",
            "2fe9ba6119aac7e2a20d6cfb69ed91afe9520f41bc7e3a903f84280f2663858d",
        ),
        (
            "glg",
            "Galician",
            "7947619c5544d86849f563bd737ad90dbea9f5319fbd838c4747a7a1cd40b260",
        ),
        (
            "grc",
            "Greek (Ancient)",
            "57b735557eeb67503803cf9f99786dd0b62417931352601952a0b1a23b6c4759",
        ),
        (
            "guj",
            "Gujarati",
            "fa69658614b4946a9afae8853d67e0689838803dfa3d12c2e35ec53ee6f8df34",
        ),
        (
            "hat",
            "Haitian Creole",
            "842e489a0e0eb12c72b5cb12e9e6624aae5928de1d097d76445474c263ce8b5a",
        ),
        (
            "heb",
            "Hebrew",
            "11f9e43ab227f786352a50f75c94c2e9906f1baba86d93276da19da7ce0904db",
        ),
        (
            "hin",
            "Hindi",
            "4c73ffc59d497c186b19d1e90f5d721d678ea6b2e277b719bee4e2af12271825",
        ),
        (
            "hrv",
            "Croatian",
            "9e515d9832ce259dbab550b1cc6b998f8b929faf2edacaaca981b05adb130571",
        ),
        (
            "hun",
            "Hungarian",
            "35067e7cfe102dcdc953f9a758fdfaa6296b17a1ee6d874ee780fa306430b9fb",
        ),
        (
            "hye",
            "Armenian",
            "b701d0d95799a716143dedb0197504e56f27a1bb133d6607ff5778c6988cb67c",
        ),
        (
            "iku",
            "Inuktitut",
            "81ef16ee0fa0a3548c8a2d1ff10786e3278b6720e51cefd9a81a506f52660223",
        ),
        (
            "ind",
            "Indonesian",
            "69786901da87ab8766c1ea7fbb10b28f2110c14da3f6c8f2735df131fba95d88",
        ),
        (
            "isl",
            "Icelandic",
            "5ec828c363f3f0062c3caf08216677cf5f3c0c981b05fab445123a16b98f10a9",
        ),
        (
            "ita",
            "Italian",
            "b8f89e1e785118dac4d51ae042c029a64edb5c3ee42ef73027a6d412748d8827",
        ),
        (
            "ita_old",
            "Italian (Old)",
            "ee85de25acf70d5eeefdb3012424814a18ab368183099cc2c3f2fe2d3dce3b02",
        ),
        (
            "jav",
            "Javanese",
            "46107b6bed3bf2d9617e5e192e52524e368242543fead1a7175c363dddd400f2",
        ),
        (
            "jpn",
            "Japanese",
            "1f5de9236d2e85f5fdf4b3c500f2d4926f8d9449f28f5394472d9e8d83b91b4d",
        ),
        (
            "jpn_vert",
            "Japanese (Vertical)",
            "bf1e2640954691797e2dc14f38533e601b59ee37958698ae0f0b81dc6f09c71b",
        ),
        (
            "kan",
            "Kannada",
            "bd31e6b6ae93271e3bcf5383d306d8eefbb91542937cd6d735a5930c970e61d8",
        ),
        (
            "kat",
            "Georgian",
            "557abb6f1c68bc1b286f1bdd00bb6b82f85a427a91899807dab6c2f6c7986731",
        ),
        (
            "kat_old",
            "Georgian (Old)",
            "7b77290303d5d88db6adc5b679d1eb876e3c62f64c8999e919bcb4608af379bc",
        ),
        (
            "kaz",
            "Kazakh",
            "fcc01eed3815a42b9c6321c4c9d3606f39b166cbf95ade98b7d8d12063eae53d",
        ),
        (
            "khm",
            "Khmer",
            "47f110575341b322052f3becbefee61a3ecf1ef549352b5d4d33d28afe30d099",
        ),
        (
            "kir",
            "Kyrgyz",
            "9777956300900b528d26932cf80693f95e75143433fb851d567194bcc38a31ae",
        ),
        (
            "kmr",
            "Kurmanji Kurdish",
            "a3ef2daa828399ca8d6ae69edfa21ed21aa5abb3f868e2024d3235406312e7b6",
        ),
        (
            "kor",
            "Korean",
            "6b85e11d9bbf07863b97b3523b1b112844c43e713df8b66418a081fd1060b3b2",
        ),
        (
            "kor_vert",
            "Korean (Vertical)",
            "c28f19dee36927baba5215fb793a3c00fff3ef2cfbcaa100122401d8f4374869",
        ),
        (
            "lao",
            "Lao",
            "20124962e93e68121e02c49a949d1f9df5db87dd62e5e4aa578362ca532444f8",
        ),
        (
            "lat",
            "Latin",
            "3859d8ba60404f4b79830622625bbc76fb4ee2808eac1ad360ffa77f0a533328",
        ),
        (
            "lav",
            "Latvian",
            "7d9eaf22254b381f18b806cd6cb647862a397a7221adbce3e22cc421793a8847",
        ),
        (
            "lit",
            "Lithuanian",
            "1e383df5b055583bc01cb5764ecdf74c540753f2cb3f8205e7105361da4bc989",
        ),
        (
            "ltz",
            "Luxembourgish",
            "5516a78efa30c050da7eb0727fec3de59670c19735c00678a67fdad98e4b3ec1",
        ),
        (
            "mal",
            "Malayalam",
            "bd05cbf1b197e7810d2903419aedb06f9ef77bfedf50b358673c1d18d707cdb4",
        ),
        (
            "mar",
            "Marathi",
            "0ba3f2d116972e72fe9e176bc84c38e81dfb6670f4ed1f7f6c8e16a27da7cb61",
        ),
        (
            "mkd",
            "Macedonian",
            "58622bf154830fa62103359938564aeb8112b929759e22a48224f3ecfaac34c6",
        ),
        (
            "mlt",
            "Maltese",
            "3040b443d5d49e4183da0eaaf58d1033c3a616153d35d2342a56777f9bbb31c7",
        ),
        (
            "mon",
            "Mongolian",
            "a151a3806d61ac43619cd383896d551ba5c3b07388ffec6fc83c8c604d677570",
        ),
        (
            "mri",
            "Maori",
            "8552be985e8fa0210d6d815d736151d645089b590a56f2d92391fb864e8bf9c9",
        ),
        (
            "msa",
            "Malay",
            "e41a3e5febfec50c90371eb1cbb17a48b10cad387900e3420b1f134c1b766cba",
        ),
        (
            "mya",
            "Burmese",
            "02aa6c25cfe9e583fa7b5d4131eac948f962308983f0f397df077dea58212b03",
        ),
        (
            "nep",
            "Nepali",
            "280ba9450b4f21afbf5985e0de87857b75a972577c50ef0603c141ddde4f1cb8",
        ),
        (
            "nld",
            "Dutch",
            "ced0e5e046a84c908a6aa7accbef9a232c4a5d9a8276691b81c6ee64d02963f6",
        ),
        (
            "nor",
            "Norwegian",
            "0451eb4f8049ae78196806bf878a389a2f40f1386fe038568cf4441226ba6ef2",
        ),
        (
            "oci",
            "Occitan",
            "747b9be4c5b80b4c730ce4f426a3b85060a1bb0de54cd566fcbdcb7f407940c9",
        ),
        (
            "ori",
            "Odia",
            "36f3135e61d501a3acfad41f5fe60b8e791274fff4c5375c969fdcca980cdbac",
        ),
        (
            "osd",
            "Orientation & Script Detection",
            "9cf5d576fcc47564f11265841e5ca839001e7e6f38ff7f7aacf46d15a96b00ff",
        ),
        (
            "pan",
            "Punjabi",
            "1ec0907fc3534065ea9ae190c6bb7ec9e5c74fd9d2fa996aaec7407f11ad8131",
        ),
        (
            "pol",
            "Polish",
            "c4476cdbc0e33d898d32345122b7be1cbf85ace15f920f06c7714756e1ef79b2",
        ),
        (
            "por",
            "Portuguese",
            "c4932b937207a9514b7514d518b931a99938c02a28a5a5a553f8599ed58b7deb",
        ),
        (
            "pus",
            "Pashto",
            "f15550bfe3a20ca781cf5afb7b2af6ee769c6521cf4bb990848e72856b484600",
        ),
        (
            "que",
            "Quechua",
            "9a3f78b010254ae237a7ca89e65e6d0c349221e437ac1575df1877e63a76bf57",
        ),
        (
            "ron",
            "Romanian",
            "9adfde6b51ba4b97efd10ea37c3070fd3fc2bad7815e81f5c3c198cd96216cc9",
        ),
        (
            "rus",
            "Russian",
            "e16e5e036cce1d9ec2b00063cf8b54472625b9e14d893a169e2b0dedeb4df225",
        ),
        (
            "san",
            "Sanskrit",
            "a399958921c64e7d2319369ade1e74b4db2577744ac5bfeabd16663cf743b91c",
        ),
        (
            "sin",
            "Sinhala",
            "bc75c6df2375a30c9f7e759fa7d4b58ae3ecf9ce72668a702d01acb13e551422",
        ),
        (
            "slk",
            "Slovak",
            "fbcc400a9c74c6a13d922fcb1211b655d1b165387b675ed75cd2dbd756b974a5",
        ),
        (
            "slv",
            "Slovenian",
            "b937632c17ce5fdf20535d25feec044da10a0c4c8234f4302d5606fd671cf60d",
        ),
        (
            "snd",
            "Sindhi",
            "f25cae3b325b0a6dc4dd5d8aeb3ac40b129a18bdd92666317022ee198f7878a7",
        ),
        (
            "spa",
            "Spanish",
            "6f2e04d02774a18f01bed44b1111f2cd7f3ba7ac9dc4373cd3f898a40ea6b464",
        ),
        (
            "spa_old",
            "Spanish (Old)",
            "11d89a6763ff134ef8f7e41b995974d36fba5d1a807156d3202d7bf991bb1823",
        ),
        (
            "sqi",
            "Albanian",
            "1d89621d9afe8ddf35b403ecf8951edea52c3a960d241f287b1a7b2c5ba8daac",
        ),
        (
            "srp",
            "Serbian",
            "aa41ae3d9cc705e60d398ab38a5c3cc8b772c0d420c7d4f0859beb13d0e321b6",
        ),
        (
            "srp_latn",
            "Serbian (Latin)",
            "54b2e001bd8a336bdffc249c1487b8b7cb712f0a031f2551930ba050ebefa2a0",
        ),
        (
            "sun",
            "Sundanese",
            "fa939213b005b3477a1032b7222f63cd0b0ac486f83fd9554caf653d6e6c6ffe",
        ),
        (
            "swa",
            "Swahili",
            "395439d1ec308535066cbaea9b15e0e4cc81f8609170af76ab7e7e8d3ec42f3e",
        ),
        (
            "swe",
            "Swedish",
            "f7304988d41f833efebcc2d529df54b1903ecebbc3da1faabd19a0fddd4fe586",
        ),
        (
            "syr",
            "Syriac",
            "7435b43466da8343619bdc43c4da8dc8581f21aab3337fa1bd22ed8a8c10af04",
        ),
        (
            "tam",
            "Tamil",
            "d02fbec24be4b07e32e80d0ccfc3b6b67a3c5d61c9d0a7c8532677990912c6ec",
        ),
        (
            "tat",
            "Tatar",
            "7ad946d753f4b9688e4e4bcf525a931f486da4aaa9020e32b6a7262718bdf093",
        ),
        (
            "tel",
            "Telugu",
            "d10691fddd5b67802e1c12800ebb321d3b8bcd8d24a2ac3ff206f93188c04ab5",
        ),
        (
            "tgk",
            "Tajik",
            "7b32ed1374649b9b44b9a20ed07f1e86c1e1004c3bd11ce182496a47a18cb321",
        ),
        (
            "tha",
            "Thai",
            "294227cc2d1292b0acb28d61d4115c88252b96d466ca90b417cf4cf0c67bf07c",
        ),
        (
            "tir",
            "Tigrinya",
            "73d7430c22a062b061f603a2c1d70c4ea4aa092f7a932a97921926e15b4fdb3d",
        ),
        (
            "ton",
            "Tongan",
            "23d36448a3c59499da59502419ffcaa279056fa369a0fa2c798e066321d01bd1",
        ),
        (
            "tur",
            "Turkish",
            "7393381111e1152420fc4092cb44eef4237580d21b92bf30d7d221aad192c6b7",
        ),
        (
            "uig",
            "Uyghur",
            "163b360268c39fc69e0c0dc9299c06dfe7a6c51ef8f33766da75022217b69b22",
        ),
        (
            "ukr",
            "Ukrainian",
            "d59e53e2bded32f4445f124b4b00240fcac7e8044c003ab822ccb94f0b3db59b",
        ),
        (
            "urd",
            "Urdu",
            "62e8250ce2a994106e313a82e26a516a39e2cf159d0ce3c5b5008387fd0d555f",
        ),
        (
            "uzb",
            "Uzbek",
            "0e39021eefe692906b50d9bd22e580fa57fe43fa35db6846ad8b6369ddc21ea8",
        ),
        (
            "uzb_cyrl",
            "Uzbek (Cyrillic)",
            "a2fe0b3f0eb4a5e46252470160ad51cc5f3c4c0f390ba67d1911beb0dbe80cc8",
        ),
        (
            "vie",
            "Vietnamese",
            "79df64caf7bcfb2a27df5042ecb6121e196eada34da774956995747636d5bfa1",
        ),
        (
            "yid",
            "Yiddish",
            "f9a3d74076460a505dc0c6b59a0f5bd1108c6436d570954223b3695988d1666d",
        ),
        (
            "yor",
            "Yoruba",
            "17ab3855f1ba9056183759a84e4c11cebf417a7d3c8c2cdcc37537d7fbffba3d",
        ),
    ];
    entries
        .iter()
        .map(|&(code, name, sha)| LanguageModelSpec {
            code: code.into(),
            display_name: name.into(),
            filename: format!("{code}.traineddata"),
            url: format!("{base}/{code}.traineddata"),
            sha256: Some(sha.into()),
        })
        .collect()
}

/// Lists all valid (non-corrupt, `>= 10_000` bytes, allowlisted) `.traineddata` codes in `models_dir`.
pub fn list_installed_languages(models_dir: &Path) -> Vec<String> {
    let allowed: HashSet<String> = allowlisted_languages()
        .into_iter()
        .map(|s| s.code)
        .collect();
    let mut langs = Vec::new();
    if let Ok(entries) = fs::read_dir(models_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("traineddata")
                && path
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() >= MIN_TRAINEDDATA_BYTES as u64)
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && allowed.contains(stem)
            {
                langs.push(stem.to_string());
            }
        }
    }
    langs.sort();
    langs.dedup();
    langs
}

/// Parses raw language tokens (supporting `"ben"`, `"ben+eng"`, `"ben,hin"`, `"bn"`, etc.)
/// into normalized deduplicated language codes.
pub fn parse_language_tokens(inputs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in inputs {
        for piece in raw.split(['+', ',', ' ']) {
            let trimmed = piece.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = normalize_lang_code(trimmed);
            if !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out
}

fn active_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join(ACTIVE_LANGUAGES_FILENAME)
}

fn load_persisted_active_languages(state_dir: &Path) -> Option<Vec<String>> {
    let raw = fs::read_to_string(active_file_path(state_dir)).ok()?;
    let parsed: Vec<String> = serde_json::from_str(&raw).ok()?;
    let cleaned: Vec<String> = parse_language_tokens(&parsed)
        .into_iter()
        .filter(|l| l != "auto" && l != "osd" && l != "equ" && l != "all")
        .take(MAX_AUTO_ACTIVE_LANGUAGES)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn atomic_write_bytes(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| VisionError::InvalidInput("target path has no parent directory".into()))?;
    fs::create_dir_all(parent)?;
    let fname = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let tmp = parent.join(format!(
        ".{fname}.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(VisionError::Io(err));
    }
    if let Err(err) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(VisionError::Io(err));
    }
    Ok(())
}

async fn download_bytes_bounded(
    mut resp: reqwest::Response,
    label: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    if let Some(cl) = resp.content_length()
        && cl > max_bytes as u64
    {
        return Err(VisionError::PayloadTooLarge(format!(
            "download '{label}' Content-Length {cl} bytes exceeds maximum {max_bytes} bytes"
        )));
    }
    let initial_cap = resp
        .content_length()
        .and_then(|cl| usize::try_from(cl.min(max_bytes as u64)).ok())
        .unwrap_or(0);
    let mut out = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        VisionError::OcrEngineFailed(format!("failed reading '{label}' stream: {e}"))
    })? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(VisionError::PayloadTooLarge(format!(
                "download '{label}' exceeded maximum allowed size of {max_bytes} bytes"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn acquire_models_lock(models_dir: &Path) -> Result<File> {
    fs::create_dir_all(models_dir)?;
    let lock_path = models_dir.join(".install.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    file.lock_exclusive()
        .map_err(|e| VisionError::Internal(format!("failed acquiring model install lock: {e}")))?;
    Ok(file)
}

async fn acquire_models_lock_async(models_dir: PathBuf) -> Result<File> {
    tokio::task::spawn_blocking(move || acquire_models_lock(&models_dir))
        .await
        .map_err(|e| VisionError::Internal(format!("model install lock join failed: {e}")))?
}

fn save_persisted_active_languages(state_dir: &Path, langs: &[String]) -> Result<()> {
    fs::create_dir_all(state_dir)?;
    let path = active_file_path(state_dir);
    let json = serde_json::to_string_pretty(langs)
        .map_err(|e| VisionError::Internal(format!("serialize active languages failed: {e}")))?;
    atomic_write_bytes(&path, json.as_bytes())
}

/// Computes the active automatic language combo for OCR when no explicit `languages` are passed:
/// - Fresh install (no extra models) -> `["eng"]` (keeps English default & OS-native OCR fast path!)
/// - After provisioning secondary language(s) via `ensure_language` -> e.g. `["ben", "eng"]`
/// - Strictly capped at `<= 3` languages so installing `"all"` never degrades OCR accuracy.
pub fn compute_auto_language_combo(models_dir: &Path, state_dir: &Path) -> Vec<String> {
    let installed: Vec<String> = list_installed_languages(models_dir)
        .into_iter()
        .filter(|l| l != "osd" && l != "equ")
        .collect();

    if let Some(persisted) = load_persisted_active_languages(state_dir) {
        let valid: Vec<String> = persisted
            .into_iter()
            .filter(|l| l == "eng" || installed.iter().any(|ins| ins == l))
            .take(MAX_AUTO_ACTIVE_LANGUAGES)
            .collect();
        if !valid.is_empty() {
            return valid;
        }
    }

    // No persisted preference yet: auto-include installed secondary models alongside `eng`
    // (prioritizing `ben` if installed, capped at 3 models total).
    let mut chosen = Vec::new();
    if installed.iter().any(|l| l == "ben") {
        chosen.push("ben".to_string());
    }
    for lang in &installed {
        if lang != "ben" && lang != "eng" && chosen.len() < (MAX_AUTO_ACTIVE_LANGUAGES - 1) {
            chosen.push(lang.clone());
        }
    }
    chosen.push("eng".to_string());
    chosen
}

/// Resolves the effective language list for any OCR operation (`observe_ui`, `screenshot_and_ocr`,
/// `inspect_image_ocr`, `find_text_in_image`).
///
/// Explicit non-empty `requested` languages (other than `"auto"`) always take precedence;
/// empty or `["auto"]` delegates to [`compute_auto_language_combo`].
pub fn resolve_effective_languages(
    models_dir: &Path,
    state_dir: &Path,
    requested: &[String],
) -> Vec<String> {
    let explicit: Vec<String> = parse_language_tokens(requested)
        .into_iter()
        .filter(|l| l != "auto" && l != "list" && l != "status")
        .collect();
    if !explicit.is_empty() {
        return explicit;
    }
    compute_auto_language_combo(models_dir, state_dir)
}

/// Builds the next active language combo when `ensure_language` installs/selects `requested_codes`.
fn compute_next_active_combo(
    requested_codes: &[String],
    was_all: bool,
    current_active: &[String],
) -> Vec<String> {
    if was_all {
        // Installing all 124 languages must NEVER activate all 124 simultaneously!
        // Keep current active combo (at most 3 models, always including `eng`).
        let mut kept: Vec<String> = current_active
            .iter()
            .filter(|l| l.as_str() != "osd" && l.as_str() != "equ")
            .take(MAX_AUTO_ACTIVE_LANGUAGES)
            .cloned()
            .collect();
        if kept.is_empty() {
            kept.push("eng".to_string());
        }
        return kept;
    }

    let usable: Vec<String> = requested_codes
        .iter()
        .filter(|l| l.as_str() != "osd" && l.as_str() != "equ")
        .cloned()
        .collect();

    if usable.is_empty() {
        return if current_active.is_empty() {
            vec!["eng".to_string()]
        } else {
            current_active.to_vec()
        };
    }

    // Explicit English-only resets back to `["eng"]` (re-enabling fast OS-native OCR on macOS/Windows).
    if usable.len() == 1 && usable[0] == "eng" {
        return vec!["eng".to_string()];
    }

    // Activate newly requested secondary language(s) alongside `eng`, capped at MAX_AUTO_ACTIVE_LANGUAGES.
    let mut next = Vec::new();
    for lang in &usable {
        if lang != "eng" && !next.contains(lang) && next.len() < (MAX_AUTO_ACTIVE_LANGUAGES - 1) {
            next.push(lang.clone());
        }
    }
    if !next.contains(&"eng".to_string()) {
        next.push("eng".to_string());
    }
    next
}

/// Attempts to copy a valid system `eng.traineddata` into `models_dir` ONLY if its SHA-256
/// matches the pinned `tessdata_fast` 4.1.0 checksum (otherwise downloads verified upstream model).
fn try_copy_system_eng(models_dir: &Path, expected_sha: Option<&str>) -> bool {
    let dest = models_dir.join("eng.traineddata");
    if dest.is_file() && verify_existing_file_sha(&dest, expected_sha) {
        return true;
    }
    let system_candidates = [
        "/usr/share/tesseract-ocr/5/tessdata/eng.traineddata",
        "/usr/share/tesseract-ocr/4.00/tessdata/eng.traineddata",
        "/usr/share/tessdata/eng.traineddata",
        "/opt/homebrew/share/tessdata/eng.traineddata",
        "/usr/local/share/tessdata/eng.traineddata",
    ];
    for candidate in system_candidates {
        let src = Path::new(candidate);
        if src.is_file()
            && verify_existing_file_sha(src, expected_sha)
            && let Ok(bytes) = fs::read(src)
            && atomic_write_bytes(&dest, &bytes).is_ok()
        {
            return true;
        }
    }
    false
}

fn verify_existing_file_sha(path: &Path, expected_sha: Option<&str>) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() || meta.len() < MIN_TRAINEDDATA_BYTES as u64 {
        return false;
    }
    let Some(expected) = expected_sha else {
        return true;
    };
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    sha256_hex(&bytes).eq_ignore_ascii_case(expected)
}

/// Ensures requested allowlisted language models exist in `models_dir`, ensures companion
/// `eng.traineddata` is present whenever a non-English language is provisioned (so `TESSDATA_PREFIX`
/// never breaks combined `<lang>+eng` OCR), and persists the active auto-selected language combo.
pub async fn ensure_languages_with_state(
    models_dir: &Path,
    state_dir: &Path,
    requested: &[String],
    list_only: bool,
    set_active: bool,
) -> Result<LanguageStatus> {
    fs::create_dir_all(models_dir)?;
    fs::create_dir_all(state_dir)?;

    let catalog = allowlisted_languages();
    let catalog_total = catalog.len();
    let tokens = parse_language_tokens(requested);
    let is_list_req =
        list_only || tokens.is_empty() || tokens.iter().all(|t| t == "list" || t == "status");

    if is_list_req {
        return Ok(LanguageStatus {
            default_language: "eng".into(),
            active: compute_auto_language_combo(models_dir, state_dir),
            installed: list_installed_languages(models_dir),
            downloaded: Vec::new(),
            catalog_total,
            models_dir: models_dir.display().to_string(),
        });
    }

    let was_all = tokens.iter().any(|t| t == "all");
    let mut expanded: Vec<String> = if was_all {
        catalog.iter().map(|c| c.code.clone()).collect()
    } else {
        tokens
            .iter()
            .filter(|t| t.as_str() != "list" && t.as_str() != "status" && t.as_str() != "auto")
            .cloned()
            .collect()
    };

    // Validate all requested codes BEFORE downloading anything.
    for code in &expanded {
        if !catalog.iter().any(|s| s.code == *code) {
            return Err(VisionError::InvalidInput(format!(
                "language '{code}' is not in the {catalog_total}-entry allowlisted tessdata_fast catalog"
            )));
        }
    }

    // Serialize concurrent installs across subagents/terminals using an exclusive file lock.
    let _install_lock = acquire_models_lock_async(models_dir.to_path_buf()).await?;

    // Companion `eng.traineddata` invariant: whenever any non-English model is provisioned,
    // make sure `eng.traineddata` is also available in `models_dir` so combined `ben+eng` with
    // `TESSDATA_PREFIX=models_dir` never fails due to a missing `eng.traineddata`.
    let eng_expected_sha = catalog
        .iter()
        .find(|s| s.code == "eng")
        .and_then(|s| s.sha256.as_deref());
    let has_non_eng = expanded
        .iter()
        .any(|c| c != "eng" && c != "osd" && c != "equ");
    if has_non_eng
        && !try_copy_system_eng(models_dir, eng_expected_sha)
        && !expanded.iter().any(|c| c == "eng")
    {
        expanded.push("eng".to_string());
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    let mut downloaded = Vec::new();

    for code in &expanded {
        let Some(spec) = catalog.iter().find(|s| s.code == *code) else {
            continue;
        };

        let dest = models_dir.join(&spec.filename);
        if verify_existing_file_sha(&dest, spec.sha256.as_deref()) {
            continue;
        }

        let resp = client.get(&spec.url).send().await.map_err(|e| {
            VisionError::OcrEngineFailed(format!("failed to download '{}': {e}", spec.url))
        })?;
        if !resp.status().is_success() {
            return Err(VisionError::OcrEngineFailed(format!(
                "model download '{}' returned HTTP {}",
                spec.url,
                resp.status()
            )));
        }
        let bytes = download_bytes_bounded(resp, &spec.filename, MAX_TRAINEDDATA_BYTES).await?;

        if bytes.len() < MIN_TRAINEDDATA_BYTES {
            return Err(VisionError::OcrEngineFailed(format!(
                "downloaded '{}' is too small ({} bytes < {}); refusing corrupt payload",
                spec.filename,
                bytes.len(),
                MIN_TRAINEDDATA_BYTES
            )));
        }

        let actual_sha = sha256_hex(&bytes);
        if let Some(expected_sha) = &spec.sha256
            && !actual_sha.eq_ignore_ascii_case(expected_sha)
        {
            return Err(VisionError::OcrEngineFailed(format!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                spec.filename, expected_sha, actual_sha
            )));
        }

        atomic_write_bytes(&dest, &bytes)?;

        // Persist SHA-256 verification receipt alongside the verified model.
        let sha_path = models_dir.join(format!("{}.sha256", spec.filename));
        let _ = atomic_write_bytes(
            &sha_path,
            format!("{actual_sha}  {}\n", spec.filename).as_bytes(),
        );

        downloaded.push(code.clone());
    }

    if set_active {
        let current = compute_auto_language_combo(models_dir, state_dir);
        let next_active = compute_next_active_combo(&tokens, was_all, &current);
        save_persisted_active_languages(state_dir, &next_active)?;
    }

    Ok(LanguageStatus {
        default_language: "eng".into(),
        active: compute_auto_language_combo(models_dir, state_dir),
        installed: list_installed_languages(models_dir),
        downloaded,
        catalog_total,
        models_dir: models_dir.display().to_string(),
    })
}

/// Convenience wrapper for callers that only pass `models_dir` (stores active state alongside `models_dir`).
pub async fn ensure_languages(
    models_dir: &Path,
    requested: &[String],
    list_only: bool,
) -> Result<LanguageStatus> {
    ensure_languages_with_state(models_dir, models_dir, requested, list_only, true).await
}

/// Returns current ONNX PP-OCR runtime & model readiness status.
pub fn onnx_engine_status(paths: &AppPaths) -> OnnxEngineStatus {
    OnnxPpOcrEngine::new(paths.clone()).status()
}

/// Pinned ONNX Runtime release specification for one `(target_os, target_arch)` pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnnxRuntimeSpec {
    /// e.g. `linux-x86_64`.
    pub platform: &'static str,
    /// Official Microsoft ONNX Runtime GitHub release archive URL.
    pub archive_url: &'static str,
    /// SHA-256 of the downloaded archive (supply-chain pin).
    pub archive_sha256: &'static str,
    /// Path of the dynamic library inside the extracted archive.
    pub dylib_relpath: &'static str,
    /// Dynamic library file name once installed into `onnx_runtime_dir`.
    pub dylib_name: &'static str,
}

/// Pinned ONNX Runtime `v1.20.1` release specs (official microsoft/onnxruntime releases).
pub fn onnx_runtime_spec() -> Option<&'static OnnxRuntimeSpec> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some(&OnnxRuntimeSpec {
            platform: "linux-x86_64",
            archive_url: "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-linux-x64-1.20.1.tgz",
            archive_sha256: "67db4dc1561f1e3fd42e619575c82c601ef89849afc7ea85a003abbac1a1a105",
            dylib_relpath: "onnxruntime-linux-x64-1.20.1/lib/libonnxruntime.so.1.20.1",
            dylib_name: "libonnxruntime.so.1.20.1",
        })
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Some(&OnnxRuntimeSpec {
            platform: "linux-aarch64",
            archive_url: "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-linux-aarch64-1.20.1.tgz",
            archive_sha256: "ae4fedbdc8c18d688c01306b4b50c63de3445cdf2dbd720e01a2fa3810b8106a",
            dylib_relpath: "onnxruntime-linux-aarch64-1.20.1/lib/libonnxruntime.so.1.20.1",
            dylib_name: "libonnxruntime.so.1.20.1",
        })
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Some(&OnnxRuntimeSpec {
            platform: "macos-aarch64",
            archive_url: "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-osx-arm64-1.20.1.tgz",
            archive_sha256: "b678fc3c2354c771fea4fba420edeccfba205140088334df801e7fc40e83a57a",
            dylib_relpath: "onnxruntime-osx-arm64-1.20.1/lib/libonnxruntime.1.20.1.dylib",
            dylib_name: "libonnxruntime.1.20.1.dylib",
        })
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        Some(&OnnxRuntimeSpec {
            platform: "macos-x86_64",
            archive_url: "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-osx-x86_64-1.20.1.tgz",
            archive_sha256: "0f73006813af2a1a5d1723ed7dfb694fc629d15037124081bb61b7bf7d99fc78",
            dylib_relpath: "onnxruntime-osx-x86_64-1.20.1/lib/libonnxruntime.1.20.1.dylib",
            dylib_name: "libonnxruntime.1.20.1.dylib",
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some(&OnnxRuntimeSpec {
            platform: "windows-x86_64",
            archive_url: "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-win-x64-1.20.1.zip",
            archive_sha256: "78d447051e48bd2e1e778bba378bec4ece11191c9e538cf7b2c4a4565e8f5581",
            dylib_relpath: "onnxruntime-win-x64-1.20.1/lib/onnxruntime.dll",
            dylib_name: "onnxruntime.dll",
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        Some(&OnnxRuntimeSpec {
            platform: "windows-aarch64",
            archive_url: "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-win-arm64-1.20.1.zip",
            archive_sha256: "21ded41cf725dec14bf138f891438afd06f5363fe8b2477049e7262bd7238ce2",
            dylib_relpath: "onnxruntime-win-arm64-1.20.1/lib/onnxruntime.dll",
            dylib_name: "onnxruntime.dll",
        })
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
    )))]
    {
        None
    }
}

/// Supported OCR script packs for PP-OCR multilingual recognition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OcrScriptPack {
    Eng,
    Latin,
    Cjk,
    Cyrillic,
    Arabic,
    Devanagari,
}

impl OcrScriptPack {
    /// Directory name under `models_dir/onnx_ppocr/`.
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Eng => "eng",
            Self::Latin => "latin",
            Self::Cjk => "cjk",
            Self::Cyrillic => "cyrillic",
            Self::Arabic => "arabic",
            Self::Devanagari => "devanagari",
        }
    }

    /// Parses a `--script` CLI value.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "eng" | "en" | "english" => Some(Self::Eng),
            "latin" => Some(Self::Latin),
            "cjk" | "zh" | "chinese" | "jpn" | "japanese" | "kor" | "korean" => Some(Self::Cjk),
            "cyrillic" | "ru" | "russian" => Some(Self::Cyrillic),
            "arabic" | "ar" => Some(Self::Arabic),
            "devanagari" | "hi" | "hindi" => Some(Self::Devanagari),
            _ => None,
        }
    }

    /// Returns true when this pack's `keys.txt` plausibly covers the requested language code.
    pub fn covers_language(self, lang: &str) -> bool {
        let lang = lang.trim().to_ascii_lowercase();
        match self {
            Self::Eng | Self::Latin => {
                matches!(
                    lang.as_str(),
                    "eng"
                        | "en"
                        | "latin"
                        | "fra"
                        | "deu"
                        | "spa"
                        | "ita"
                        | "por"
                        | "nld"
                        | "pol"
                        | "tur"
                        | "vie"
                )
            }
            Self::Cjk => matches!(
                lang.as_str(),
                "cjk"
                    | "zh"
                    | "chi_sim"
                    | "chi_tra"
                    | "jpn"
                    | "kor"
                    | "japanese"
                    | "korean"
                    | "chinese"
            ),
            Self::Cyrillic => matches!(
                lang.as_str(),
                "cyrillic" | "ru" | "rus" | "ukr" | "bel" | "bul" | "kaz" | "russian"
            ),
            Self::Arabic => matches!(
                lang.as_str(),
                "arabic" | "ar" | "ara" | "fas" | "per" | "urd"
            ),
            Self::Devanagari => matches!(
                lang.as_str(),
                "devanagari" | "hi" | "hin" | "mar" | "nep" | "san" | "hindi"
            ),
        }
    }
}

/// All script packs in routing preference order (English/Latin first as fallbacks).
/// `bengali` is intentionally absent: no upstream ONNX PP-OCR pack exists for it, so
/// Bengali requests fail closed here and the OCR router falls back to Tesseract.
pub const OCR_SCRIPT_PACKS: [OcrScriptPack; 6] = [
    OcrScriptPack::Eng,
    OcrScriptPack::Latin,
    OcrScriptPack::Cjk,
    OcrScriptPack::Cyrillic,
    OcrScriptPack::Arabic,
    OcrScriptPack::Devanagari,
];

/// Selects the installed script pack whose `keys.txt` covers the requested languages,
/// preferring packs that match the FIRST requested language, falling back to any
/// covering pack, then to English/Latin if present.
pub fn select_script_pack(models_dir: &Path, languages: &[String]) -> Option<OcrScriptPack> {
    let installed = |pack: OcrScriptPack| {
        models_dir
            .join("onnx_ppocr")
            .join(pack.dir_name())
            .join("keys.txt")
            .is_file()
    };
    if let Some(primary) = languages.iter().find_map(|lang| {
        OCR_SCRIPT_PACKS
            .iter()
            .copied()
            .find(|p| p.covers_language(lang) && installed(*p))
    }) {
        return Some(primary);
    }
    OCR_SCRIPT_PACKS.iter().copied().find(|p| installed(*p))
}

/// One pinned file inside a script pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedPackFile {
    pub filename: &'static str,
    pub url: &'static str,
    /// SHA-256 of the exact bytes the URL serves (independently verified at pin time).
    pub sha256: &'static str,
}

/// One pinned multilingual PP-OCR script pack (det is shared; rec + dict are per-script).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedScriptPack {
    pub script: OcrScriptPack,
    pub det: PinnedPackFile,
    pub rec: PinnedPackFile,
    pub keys: PinnedPackFile,
}

const DET_URL: &str = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/det/ch_PP-OCRv4_det_mobile.onnx";

/// Verified pack table. Every SHA-256 was computed from the exact bytes served by the URL
/// at pin time (2026-12-08) and is re-verified on every download. `bengali` has NO upstream
/// ONNX pack (PaddleOCR never published one); requesting it fails closed instead of
/// downloading unverified files — Bengali OCR falls back to Tesseract at the router level.
pub fn pinned_script_packs() -> &'static [PinnedScriptPack] {
    &[
        PinnedScriptPack {
            script: OcrScriptPack::Eng,
            det: PinnedPackFile {
                filename: "det.onnx",
                url: DET_URL,
                sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
            },
            rec: PinnedPackFile {
                filename: "rec.onnx",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/rec/en_PP-OCRv4_rec_mobile.onnx",
                sha256: "e8770c967605983d1570cdf5352041dfb68fa0c21664f49f47b155abd3e0e318",
            },
            keys: PinnedPackFile {
                filename: "keys.txt",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/paddle/PP-OCRv4/rec/en_PP-OCRv4_rec_mobile/en_dict.txt",
                sha256: "5662df9d2d03f0e8ca0d3b0649d6acbab904b6a14b3d3521463c71c37c668ce3",
            },
        },
        PinnedScriptPack {
            script: OcrScriptPack::Latin,
            det: PinnedPackFile {
                filename: "det.onnx",
                url: DET_URL,
                sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
            },
            rec: PinnedPackFile {
                filename: "rec.onnx",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/rec/latin_PP-OCRv3_rec_mobile.onnx",
                sha256: "e9d7a33667e8aaa702862975186adf2012e3f390cc0f9422865957125f8071cf",
            },
            keys: PinnedPackFile {
                filename: "keys.txt",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/paddle/PP-OCRv4/rec/latin_PP-OCRv3_rec_mobile/latin_dict.txt",
                sha256: "8e6d4e3629788c35c31f7e530287d6147b549bb7a265bd6708bb281134429e2c",
            },
        },
        PinnedScriptPack {
            script: OcrScriptPack::Cjk,
            det: PinnedPackFile {
                filename: "det.onnx",
                url: DET_URL,
                sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
            },
            rec: PinnedPackFile {
                filename: "rec.onnx",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/rec/ch_PP-OCRv4_rec_mobile.onnx",
                sha256: "48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b",
            },
            keys: PinnedPackFile {
                filename: "keys.txt",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/paddle/PP-OCRv4/rec/ch_PP-OCRv4_rec_mobile/ppocr_keys_v1.txt",
                sha256: "28b2362ad4ab2dc38769aa72feb535e3a9ddb3fd2a7585a05920e6393b1dc7f7",
            },
        },
        PinnedScriptPack {
            script: OcrScriptPack::Cyrillic,
            det: PinnedPackFile {
                filename: "det.onnx",
                url: DET_URL,
                sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
            },
            rec: PinnedPackFile {
                filename: "rec.onnx",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/rec/cyrillic_PP-OCRv3_rec_mobile.onnx",
                sha256: "1efb65bdc460af1c0e8733d005b20952b17ca5aac10ddb56c968333791c5eaa3",
            },
            keys: PinnedPackFile {
                filename: "keys.txt",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/paddle/PP-OCRv4/rec/cyrillic_PP-OCRv3_rec_mobile/cyrillic_dict.txt",
                sha256: "369a82c6c8c479784a5d726448b83b1eafb5fef0a4129a5eaa3929625ddcd132",
            },
        },
        PinnedScriptPack {
            script: OcrScriptPack::Arabic,
            det: PinnedPackFile {
                filename: "det.onnx",
                url: DET_URL,
                sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
            },
            rec: PinnedPackFile {
                filename: "rec.onnx",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/rec/arabic_PP-OCRv4_rec_mobile.onnx",
                sha256: "4a9011bef71687bb84288dc86ad2471bd5d37b717ddf672dd156f9e7a5601bac",
            },
            keys: PinnedPackFile {
                filename: "keys.txt",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/paddle/PP-OCRv4/rec/arabic_PP-OCRv4_rec_mobile/arabic_dict.txt",
                sha256: "637c27c88512c22089bef927b34ada08f748dc132ac70facd68d8202384c2726",
            },
        },
        PinnedScriptPack {
            script: OcrScriptPack::Devanagari,
            det: PinnedPackFile {
                filename: "det.onnx",
                url: DET_URL,
                sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
            },
            rec: PinnedPackFile {
                filename: "rec.onnx",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/rec/devanagari_PP-OCRv4_rec_mobile.onnx",
                sha256: "a62b6148303187907aa0b0d3a0125bdc62557d07966468cab9056949e36035e8",
            },
            keys: PinnedPackFile {
                filename: "keys.txt",
                url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/paddle/PP-OCRv4/rec/devanagari_PP-OCRv4_rec_mobile/devanagari_dict.txt",
                sha256: "b5f1be6d8bbff1a19fb96c5d4ca96a423380234bb7d2ce0e07b5838adb4d18ea",
            },
        },
    ]
}

/// Maximum archive size accepted when downloading the pinned ONNX Runtime release (256 MiB).
pub const MAX_ONNX_RUNTIME_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Streams one pinned file into memory under the pack download cap and verifies its
/// SHA-256 against the pin BEFORE anything touches disk.
async fn download_pinned_bounded(
    client: &reqwest::Client,
    file: &PinnedPackFile,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    if !file.url.starts_with("https://") {
        return Err(VisionError::InvalidInput(format!(
            "refusing non-HTTPS model URL for {}: {}",
            file.filename, file.url
        )));
    }
    let resp = client.get(file.url).send().await.map_err(|e| {
        VisionError::OcrEngineFailed(format!(
            "failed downloading {} from '{}': {e}",
            file.filename, file.url
        ))
    })?;
    if !resp.status().is_success() {
        return Err(VisionError::OcrEngineFailed(format!(
            "download '{}' returned HTTP {}",
            file.url,
            resp.status()
        )));
    }
    let bytes = download_bytes_bounded(resp, file.filename, max_bytes).await?;
    let digest = sha256_hex(&bytes);
    if digest != file.sha256 {
        return Err(VisionError::OcrEngineFailed(format!(
            "supply-chain pin violation for {}: computed sha256 {digest} does not match pinned {}",
            file.filename, file.sha256
        )));
    }
    Ok(bytes)
}

/// Installs one pinned script pack (`det.onnx`, `rec.onnx`, `keys.txt`) under
/// `models_dir/onnx_ppocr/<script>/`, verifying SHA-256 pins before any write.
pub async fn install_script_pack(paths: &AppPaths, script: OcrScriptPack) -> Result<PathBuf> {
    let Some(pack) = pinned_script_packs().iter().find(|p| p.script == script) else {
        return Err(VisionError::InvalidInput(format!(
            "no pinned ONNX PP-OCR pack exists upstream for script '{}' (Tesseract covers this script; available packs: eng, latin, cjk, cyrillic, arabic, devanagari)",
            script.dir_name()
        )));
    };

    let pack_dir = paths
        .models_dir()
        .join("onnx_ppocr")
        .join(script.dir_name());
    fs::create_dir_all(&pack_dir)?;
    let _install_lock = acquire_models_lock_async(pack_dir.clone()).await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    for file in [&pack.det, &pack.rec, &pack.keys] {
        let dest = pack_dir.join(file.filename);
        if dest.is_file() && fs::read(&dest).is_ok_and(|bytes| sha256_hex(&bytes) == file.sha256) {
            continue;
        }
        let bytes = download_pinned_bounded(&client, file, MAX_ONNX_MODEL_BYTES).await?;
        atomic_write_bytes(&dest, &bytes)?;
    }
    Ok(pack_dir)
}

/// Downloads the pinned official ONNX Runtime release for the current
/// `(target_os, target_arch)`, verifies the archive SHA-256 pin, extracts the dynamic
/// library (and its versioned symlinks) into `onnx_runtime_dir`, and returns the dylib path.
/// Archive formats: `.tgz` on Linux/macOS, `.zip` on Windows. Extraction is pure Rust
/// (`flate2` + `tar` / `zip`), with a 256 MiB streaming cap and entry-name sanitization.
pub async fn install_onnx_runtime(paths: &AppPaths) -> Result<PathBuf> {
    let Some(spec) = onnx_runtime_spec() else {
        return Err(VisionError::UnsupportedCapability(format!(
            "no pinned ONNX Runtime release for {}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )));
    };
    let runtime_dir = paths.onnx_runtime_dir();
    fs::create_dir_all(&runtime_dir)?;
    let _install_lock = acquire_models_lock_async(runtime_dir.clone()).await?;

    let dylib_dest = runtime_dir.join(spec.dylib_name);
    let receipt_path = runtime_dir.join(format!("{}.sha256", spec.dylib_name));
    if dylib_dest.is_file() {
        let receipt_ok = if receipt_path.is_file() {
            fs::read_to_string(&receipt_path)
                .ok()
                .and_then(|s| s.split_whitespace().next().map(str::to_string))
                .is_some_and(|expected| verify_existing_file_sha(&dylib_dest, Some(&expected)))
        } else {
            true
        };
        if receipt_ok {
            return Ok(dylib_dest);
        }
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;
    if !spec.archive_url.starts_with("https://") {
        return Err(VisionError::InvalidInput(
            "non-HTTPS runtime archive URL".into(),
        ));
    }
    let resp = client
        .get(spec.archive_url)
        .send()
        .await
        .map_err(|e| VisionError::OcrEngineFailed(format!("runtime download failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(VisionError::OcrEngineFailed(format!(
            "runtime archive '{}' returned HTTP {}",
            spec.archive_url,
            resp.status()
        )));
    }
    let archive = download_bytes_bounded(
        resp,
        "onnxruntime archive",
        usize::try_from(MAX_ONNX_RUNTIME_ARCHIVE_BYTES).unwrap_or(usize::MAX),
    )
    .await?;
    let digest = sha256_hex(&archive);
    if digest != spec.archive_sha256 {
        return Err(VisionError::OcrEngineFailed(format!(
            "supply-chain pin violation for ONNX Runtime archive: computed {digest} != pinned {}",
            spec.archive_sha256
        )));
    }

    extract_runtime_dylib(&archive, spec, &runtime_dir)?;
    if let Ok(dylib_bytes) = fs::read(&dylib_dest) {
        let dylib_sha = sha256_hex(&dylib_bytes);
        let _ = atomic_write_bytes(
            &receipt_path,
            format!("{dylib_sha}  {}\n", spec.dylib_name).as_bytes(),
        );
    }
    Ok(dylib_dest)
}

/// Extracts only the dynamic library (plus versioned symlink siblings) from the verified
/// archive. Entry names are sanitized against path traversal; unknown entries are skipped.
fn extract_runtime_dylib(archive: &[u8], spec: &OnnxRuntimeSpec, runtime_dir: &Path) -> Result<()> {
    let is_zip = spec.archive_url.to_ascii_lowercase().ends_with(".zip");

    if is_zip {
        let cursor = std::io::Cursor::new(archive);
        let mut zip = zip::ZipArchive::new(cursor)
            .map_err(|e| VisionError::Internal(format!("zip open failed: {e}")))?;
        for index in 0..zip.len() {
            let mut entry = zip
                .by_index(index)
                .map_err(|e| VisionError::Internal(format!("zip entry read failed: {e}")))?;
            let name = entry
                .name()
                .map_err(|e| VisionError::Internal(format!("zip entry name invalid: {e}")))?
                .into_owned();
            if name.ends_with('/') {
                continue;
            }
            let base = Path::new(&name)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if base == spec.dylib_name || is_versioned_dylib_sibling(base, spec.dylib_name) {
                let mut out = Vec::with_capacity(entry.size() as usize);
                std::io::copy(&mut entry, &mut out)
                    .map_err(|e| VisionError::Internal(format!("zip extract failed: {e}")))?;
                atomic_write_bytes(&runtime_dir.join(base), &out)?;
            }
        }
    } else {
        let gz = flate2::read::GzDecoder::new(archive);
        let mut tar = tar::Archive::new(gz);
        for entry in tar
            .entries()
            .map_err(|e| VisionError::Internal(format!("tar read failed: {e}")))?
        {
            let mut entry =
                entry.map_err(|e| VisionError::Internal(format!("tar entry failed: {e}")))?;
            let path = entry
                .path()
                .map_err(|e| VisionError::Internal(format!("tar path failed: {e}")))?
                .to_path_buf();
            let Some(base) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if entry.header().entry_type().is_symlink() || base.contains('/') {
                continue;
            }
            if base == spec.dylib_name || is_versioned_dylib_sibling(base, spec.dylib_name) {
                let mut out = Vec::new();
                std::io::copy(&mut entry, &mut out)
                    .map_err(|e| VisionError::Internal(format!("tar extract failed: {e}")))?;
                atomic_write_bytes(&runtime_dir.join(base), &out)?;
            }
        }
    }

    if !runtime_dir.join(spec.dylib_name).is_file() {
        return Err(VisionError::OcrEngineFailed(format!(
            "archive verified but '{}' not found inside release",
            spec.dylib_relpath
        )));
    }
    Ok(())
}

/// Returns true when `base` is a versioned symlink sibling of the pinned dylib
/// (e.g. `libonnxruntime.so.1`, `libonnxruntime.dylib`) so dlopen's version resolution works.
fn is_versioned_dylib_sibling(base: &str, pinned_name: &str) -> bool {
    let stem_ok = base
        .split('.')
        .next()
        .is_some_and(|stem| pinned_name.split('.').next().is_some_and(|p| stem == p));
    // Extension detection via dot-segment match (handles versioned `libonnxruntime.so.1`
    // and `libonnxruntime.1.20.1.dylib` names without case-sensitive suffix checks).
    let marker_ok = base
        .to_ascii_lowercase()
        .split('.')
        .any(|segment| matches!(segment, "so" | "dylib" | "dll"));
    stem_ok && base != pinned_name && marker_ok
}

/// Installs or verifies the optional ONNX PP-OCR model bundle (`det.onnx`, `rec.onnx`, `keys.txt`)
/// from allowlisted HTTPS endpoints into `paths.models_dir().join("onnx_ppocr")`.
pub async fn install_onnx_ppocr_models(
    paths: &AppPaths,
    det_url: &str,
    rec_url: &str,
    keys_url: &str,
) -> Result<OnnxEngineStatus> {
    let model_dir = paths.models_dir().join("onnx_ppocr");
    fs::create_dir_all(&model_dir)?;
    fs::create_dir_all(paths.onnx_runtime_dir())?;
    let _install_lock = acquire_models_lock_async(model_dir.clone()).await?;

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if attempt.url().scheme() != "https" {
                attempt.error("refusing HTTPS->HTTP redirect downgrade")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    let allowed_hosts: &[&str] = &[
        "huggingface.co",
        "github.com",
        "raw.githubusercontent.com",
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
    ];

    for (filename, url, min_bytes) in [
        ("det.onnx", det_url, 10_000_usize),
        ("rec.onnx", rec_url, 10_000_usize),
        ("keys.txt", keys_url, 64_usize),
    ] {
        let dest = model_dir.join(filename);
        if dest.is_file() {
            continue;
        }
        let parsed = reqwest::Url::parse(url).map_err(|e| {
            VisionError::InvalidInput(format!("invalid model URL for {filename}: {e}"))
        })?;
        let host_ok = parsed.host_str().is_some_and(|h| {
            allowed_hosts
                .iter()
                .any(|allowed| h.eq_ignore_ascii_case(allowed))
        });
        if parsed.scheme() != "https" || !host_ok {
            return Err(VisionError::InvalidInput(format!(
                "refusing unallowlisted or non-HTTPS model URL for {filename}: {url}"
            )));
        }
        let resp = client.get(url).send().await.map_err(|e| {
            VisionError::OcrEngineFailed(format!("failed downloading {filename} from '{url}': {e}"))
        })?;
        if !resp.status().is_success() {
            return Err(VisionError::OcrEngineFailed(format!(
                "download '{url}' returned HTTP {}",
                resp.status()
            )));
        }
        let bytes = download_bytes_bounded(resp, filename, MAX_ONNX_MODEL_BYTES).await?;
        if bytes.len() < min_bytes {
            return Err(VisionError::OcrEngineFailed(format!(
                "downloaded {filename} is unexpectedly small ({} bytes)",
                bytes.len()
            )));
        }
        atomic_write_bytes(&dest, &bytes)?;
        let digest = sha256_hex(&bytes);
        let _ = atomic_write_bytes(
            &model_dir.join(format!("{filename}.sha256")),
            format!("{digest}  {filename}\n").as_bytes(),
        );
    }

    Ok(onnx_engine_status(paths))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn write_dummy_model(dir: &Path, code: &str) {
        fs::create_dir_all(dir).unwrap();
        let bytes = vec![0x42_u8; MIN_TRAINEDDATA_BYTES + 128];
        fs::write(dir.join(format!("{code}.traineddata")), bytes).unwrap();
    }

    #[test]
    fn allowlisted_catalog_has_over_120_unique_tessdata_fast_languages() {
        let catalog = allowlisted_languages();
        assert!(catalog.len() >= 123, "got {}", catalog.len());

        let mut seen = HashSet::new();
        for entry in &catalog {
            assert!(
                seen.insert(entry.code.as_str()),
                "duplicate language code: {}",
                entry.code
            );
            assert!(entry.url.starts_with("https://"));
            assert!(entry.filename.ends_with(".traineddata"));
            let sha = entry
                .sha256
                .as_deref()
                .expect("every allowlisted model must have a pinned SHA-256");
            assert_eq!(sha.len(), 64, "invalid sha256 length for {}", entry.code);
            assert!(
                sha.chars().all(|c| c.is_ascii_hexdigit()),
                "non-hex sha256 for {}",
                entry.code
            );
        }

        for required in [
            "eng", "ben", "hin", "ara", "jpn", "kor", "chi_sim", "chi_tra", "urd", "tam", "tha",
            "vie", "rus", "deu", "fra", "spa",
        ] {
            assert!(seen.contains(required), "missing required lang {required}");
        }
    }

    #[test]
    fn gate0_language_defaults_to_eng_auto_activates_secondary_and_caps_at_three() {
        let base = std::env::temp_dir().join(format!(
            "smv-lang-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let models = base.join("models");
        let state = base.join("state");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&state).unwrap();

        // 1. Fresh install -> strictly English default.
        assert_eq!(
            resolve_effective_languages(&models, &state, &[]),
            vec!["eng".to_string()]
        );

        // 2. User installs `ben` + `eng` -> auto combo activates `["ben", "eng"]`.
        write_dummy_model(&models, "eng");
        write_dummy_model(&models, "ben");
        assert_eq!(
            resolve_effective_languages(&models, &state, &[]),
            vec!["ben".to_string(), "eng".to_string()]
        );

        // 3. Even if 5 languages are installed on disk, auto combo is strictly capped at <= 3.
        write_dummy_model(&models, "hin");
        write_dummy_model(&models, "jpn");
        write_dummy_model(&models, "ara");
        let auto_capped = resolve_effective_languages(&models, &state, &[]);
        assert_eq!(auto_capped.len(), MAX_AUTO_ACTIVE_LANGUAGES);
        assert_eq!(auto_capped[0], "ben");
        assert_eq!(auto_capped.last().map(String::as_str), Some("eng"));

        // 4. Persisted reset to English-only returns `["eng"]`.
        save_persisted_active_languages(&state, &["eng".to_string()]).unwrap();
        assert_eq!(
            resolve_effective_languages(&models, &state, &[]),
            vec!["eng".to_string()]
        );

        // 5. Explicit `+`-separated override always wins.
        assert_eq!(
            resolve_effective_languages(&models, &state, &["bn+en".to_string()]),
            vec!["ben".to_string(), "eng".to_string()]
        );

        // 6. `"all"` keeps active combo bounded to <= 3.
        let after_all =
            compute_next_active_combo(&["all".to_string()], true, &["ben".into(), "eng".into()]);
        assert_eq!(after_all, vec!["ben".to_string(), "eng".to_string()]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn onnx_script_pack_selector_routes_bengali_cjk_arabic_to_matching_pack() {
        use OcrScriptPack::{Arabic, Cjk, Cyrillic, Devanagari, Eng, Latin};

        // Script parsing accepts canonical + alias names; bengali has no ONNX pack.
        for (raw, expected) in [
            ("eng", Eng),
            ("latin", Latin),
            ("cjk", Cjk),
            ("cyrillic", Cyrillic),
            ("arabic", Arabic),
            ("devanagari", Devanagari),
        ] {
            assert_eq!(OcrScriptPack::parse(raw), Some(expected), "parse {raw}");
        }
        assert_eq!(OcrScriptPack::parse("bengali"), None);

        // Language coverage routing: CJK langs -> Cjk pack, Arabic langs -> Arabic pack.
        assert_eq!(
            OCR_SCRIPT_PACKS
                .iter()
                .copied()
                .find(|p| p.covers_language("jpn")),
            Some(Cjk)
        );
        assert_eq!(
            OCR_SCRIPT_PACKS
                .iter()
                .copied()
                .find(|p| p.covers_language("ara")),
            Some(Arabic)
        );
        assert_eq!(
            OCR_SCRIPT_PACKS
                .iter()
                .copied()
                .find(|p| p.covers_language("hin")),
            Some(Devanagari)
        );

        // NO upstream ONNX pack covers Bengali (PaddleOCR never published one); the selector
        // reports no covering pack so the OCR router falls back to Tesseract instead of
        // downloading unverified files.
        assert!(
            OCR_SCRIPT_PACKS.iter().all(|p| !p.covers_language("ben")),
            "bengali must not be claimed by any pinned pack"
        );

        // Selector picks the installed pack covering the primary language.
        let dir = std::env::temp_dir().join(format!(
            "smv-pack-select-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("onnx_ppocr/arabic")).unwrap();
        fs::write(dir.join("onnx_ppocr/arabic/keys.txt"), b"x").unwrap();
        assert_eq!(
            select_script_pack(&dir, &["ara".into(), "eng".into()]),
            Some(Arabic)
        );
        // Uncovered language lists fall back to any installed pack (never zero models when
        // one exists), and report None only when nothing is installed.
        assert_eq!(select_script_pack(&dir, &["jpn".into()]), Some(Arabic));
        assert_eq!(select_script_pack(&dir, &["ben".into()]), Some(Arabic));
        let empty_dir = std::env::temp_dir().join(format!(
            "smv-pack-select-empty-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&empty_dir).unwrap();
        assert_eq!(select_script_pack(&empty_dir, &["ara".into()]), None);
        let _ = fs::remove_dir_all(&empty_dir);
        let _ = fs::remove_dir_all(&dir);

        // Every pinned pack verifies its own SHA-256 format and HTTPS URLs.
        for pack in pinned_script_packs() {
            for file in [&pack.det, &pack.rec, &pack.keys] {
                assert!(file.url.starts_with("https://"));
                assert_eq!(file.sha256.len(), 64, "{} pin", file.filename);
                assert!(
                    file.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                    "{} pin must be hex",
                    file.filename
                );
            }
        }
    }
}
