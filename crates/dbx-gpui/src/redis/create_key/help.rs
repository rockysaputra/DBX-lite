//! The key types the Create key dialog offers and their help (`lib/redis/redisCreateKeyTypeHelp.ts`,
//! `RedisKeyBrowser.vue:426-500`). Pure.

/// `RedisCreateKeyType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CreateKeyType {
    String,
    Hash,
    List,
    Set,
    Zset,
    Stream,
    Json,
}

/// `createKeyTypeOptions`, in the select's order.
pub const CREATE_KEY_TYPES: [CreateKeyType; 7] = [
    CreateKeyType::String,
    CreateKeyType::Hash,
    CreateKeyType::List,
    CreateKeyType::Set,
    CreateKeyType::Zset,
    CreateKeyType::Stream,
    CreateKeyType::Json,
];

impl CreateKeyType {
    /// The option value (`REDIS_CREATE_KEY_TYPE_VALUES`).
    pub fn value(self) -> &'static str {
        match self {
            CreateKeyType::String => "string",
            CreateKeyType::Hash => "hash",
            CreateKeyType::List => "list",
            CreateKeyType::Set => "set",
            CreateKeyType::Zset => "zset",
            CreateKeyType::Stream => "stream",
            CreateKeyType::Json => "json",
        }
    }

    /// The option label (a fixed English name in Vue, not translated).
    pub fn label(self) -> &'static str {
        match self {
            CreateKeyType::String => "String",
            CreateKeyType::Hash => "Hash",
            CreateKeyType::List => "List",
            CreateKeyType::Set => "Set",
            CreateKeyType::Zset => "Sorted Set",
            CreateKeyType::Stream => "Stream",
            CreateKeyType::Json => "JSON",
        }
    }

    /// An exact option value.
    pub fn from_value(value: &str) -> Option<CreateKeyType> {
        CREATE_KEY_TYPES.into_iter().find(|ty| ty.value() == value)
    }

    /// `redis.createKeyTypeHelp.<type>`.
    pub fn help_message_key(self) -> &'static str {
        match self {
            CreateKeyType::String => "redis.createKeyTypeHelp.string",
            CreateKeyType::Hash => "redis.createKeyTypeHelp.hash",
            CreateKeyType::List => "redis.createKeyTypeHelp.list",
            CreateKeyType::Set => "redis.createKeyTypeHelp.set",
            CreateKeyType::Zset => "redis.createKeyTypeHelp.zset",
            CreateKeyType::Stream => "redis.createKeyTypeHelp.stream",
            CreateKeyType::Json => "redis.createKeyTypeHelp.json",
        }
    }
}

/// `getRedisCreateKeyTypeHelp`: the offered type of a raw name (trimmed, lower case), `None` for any other.
pub fn help_key(raw: &str) -> Option<CreateKeyType> {
    CreateKeyType::from_value(&crate::redis::keylist::pattern::js_trim(raw).to_lowercase())
}

/// `redisCreateKeyTypeHelpOptionOnOpen`: the selected offered type, whose help shows when the select opens.
pub fn help_on_open(raw: &str) -> Option<CreateKeyType> {
    help_key(raw)
}

/// `shouldActivateRedisCreateKeyTypeHelpOnFocus`: only a focus reached by Arrow navigation moves the help.
pub fn should_activate_help_on_focus(opened_by_arrow: bool, keyboard_navigating: bool) -> bool {
    opened_by_arrow || keyboard_navigating
}
