//! Redis value codecs (P5.3 Task 2): pure, synchronous, no GPUI. Every function here may run on the
//! background executor (plan rule 3). The Pickle, PHP serialize, Java serialization and Protobuf codecs are
//! cut by the owner: their ids parse and are listed, but `Codec::is_enabled` is false.

pub mod base64;
pub mod compress;
pub mod js;
pub mod msgpack;

use gpui_kit::App;

use crate::i18n::t;

pub use self::base64::{decode_base64_redis_value, encode_base64};
pub use self::compress::{
    decompress, is_gzip_magic, Algorithm, DecompressFail, DecompressOptions, Decompressed, DECOMPRESS_MAX_OUTPUT_BYTES,
};
pub use self::js::{decode_text_fatal, decode_text_lossy, js_object_key_order, js_parse_float, json_number};
pub use self::msgpack::{decode_msgpack, MsgpackDetail};

/// `RedisValueCodec` (`RVP:9`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    None,
    Gzip,
    Zlib,
    Deflate,
    Base64,
    Msgpack,
    Pickle,
    PhpSerialize,
    Protobuf,
    JavaSerialize,
}

/// `REDIS_VALUE_CODEC_ORDER` (`RVP:14`).
pub const CODEC_ORDER: [Codec; 10] = [
    Codec::None,
    Codec::Gzip,
    Codec::Zlib,
    Codec::Deflate,
    Codec::Base64,
    Codec::Msgpack,
    Codec::Pickle,
    Codec::PhpSerialize,
    Codec::JavaSerialize,
    Codec::Protobuf,
];

impl Codec {
    pub fn id(self) -> &'static str {
        match self {
            Codec::None => "none",
            Codec::Gzip => "gzip",
            Codec::Zlib => "zlib",
            Codec::Deflate => "deflate",
            Codec::Base64 => "base64",
            Codec::Msgpack => "msgpack",
            Codec::Pickle => "pickle",
            Codec::PhpSerialize => "phpserialize",
            Codec::Protobuf => "protobuf",
            Codec::JavaSerialize => "javaserialize",
        }
    }

    /// `isRedisValueCodec` (`RVP:24-26`): the ten ids, exactly.
    pub fn parse(id: &str) -> Option<Codec> {
        CODEC_ORDER.into_iter().find(|codec| codec.id() == id)
    }

    /// `isDecompressCodec` (`RVP:28-30`).
    pub fn is_decompress(self) -> bool {
        matches!(self, Codec::Gzip | Codec::Zlib | Codec::Deflate)
    }

    /// `isStructuredCodec` (`RVP:36-38`).
    pub fn is_structured(self) -> bool {
        matches!(self, Codec::Pickle | Codec::Msgpack | Codec::PhpSerialize | Codec::Protobuf | Codec::JavaSerialize)
    }

    /// False for the four codecs the owner cut (R6): their buttons are drawn disabled.
    pub fn is_enabled(self) -> bool {
        !matches!(self, Codec::Pickle | Codec::PhpSerialize | Codec::Protobuf | Codec::JavaSerialize)
    }

    /// The decompression algorithm a decompress codec forces.
    pub fn algorithm(self) -> Option<Algorithm> {
        match self {
            Codec::Gzip => Some(Algorithm::Gzip),
            Codec::Zlib => Some(Algorithm::Zlib),
            Codec::Deflate => Some(Algorithm::Deflate),
            _ => None,
        }
    }

    /// `redisCodecLabel` (`RVV:1399-1421`).
    pub fn label(self, cx: &App) -> String {
        match self {
            Codec::Gzip => "GZip".to_owned(),
            Codec::Zlib => "Zlib".to_owned(),
            Codec::Deflate => "Deflate".to_owned(),
            Codec::Base64 => t(cx, "redis.codecBase64").to_string(),
            Codec::Msgpack => "Msgpack".to_owned(),
            Codec::Pickle => "Pickle".to_owned(),
            Codec::PhpSerialize => "PHP Serialize".to_owned(),
            Codec::Protobuf => "Protobuf".to_owned(),
            Codec::JavaSerialize => "Java Serialized".to_owned(),
            Codec::None => t(cx, "redis.codecNone").to_string(),
        }
    }
}
