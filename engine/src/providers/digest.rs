//! Content digests the Engine can compute for a local replica.
//!
//! Each provider reports one digest algorithm for file content. Local replicas are hashed the
//! same way, so equal content compares equal without being transferred.
use crate::models::Checksum;
use sha2::{Digest, Sha256};

/// Content digest algorithm of a provider, selected once for an admitted synchronization root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentStrategy {
    /// SHA-256 of the whole content.
    Sha256,
    /// Dropbox content hash: SHA-256 of the concatenated SHA-256 digests of 4 MiB blocks.
    /// See <https://www.dropbox.com/developers/reference/content-hash>.
    DropboxContentHash,
    /// Microsoft QuickXorHash, the only digest OneDrive reports for every kind of account.
    /// See <https://learn.microsoft.com/onedrive/developer/code-snippets/quickxorhash>.
    QuickXor,
}

impl ContentStrategy {
    const ALL: [Self; 3] = [Self::Sha256, Self::DropboxContentHash, Self::QuickXor];

    /// The digest comparable with the content digests of the provider `id`; None for an
    /// unregistered provider.
    pub(crate) fn for_provider(id: &crate::ProviderId) -> Option<Self> {
        match id.0.as_str() {
            super::google::ID => Some(super::google::CONTENT_STRATEGY),
            super::dropbox::ID => Some(super::dropbox::CONTENT_STRATEGY),
            super::onedrive::ID => Some(super::onedrive::CONTENT_STRATEGY),
            _ => None,
        }
    }

    /// The strategy that computed `checksum`; None for an unsupported algorithm.
    pub(crate) fn of(checksum: &Checksum) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|strategy| strategy.algorithm() == checksum.algorithm)
    }

    /// Algorithm name stored with each [`Checksum`].
    pub(crate) fn algorithm(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::DropboxContentHash => "dropbox-content-hash",
            Self::QuickXor => "quickxor",
        }
    }

    /// Whether `value` is a well-formed digest in lowercase or uppercase hexadecimal.
    pub(crate) fn valid(self, value: &str) -> bool {
        let length = match self {
            Self::Sha256 | Self::DropboxContentHash => 64,
            Self::QuickXor => 40,
        };
        value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    /// `value` as a checksum of this algorithm, or None when it is malformed.
    pub(crate) fn checksum(self, value: &str) -> Option<Checksum> {
        self.valid(value).then(|| Checksum {
            algorithm: self.algorithm().into(),
            value: value.to_ascii_lowercase(),
        })
    }

    pub(crate) fn start(self) -> ContentDigest {
        ContentDigest(match self {
            Self::Sha256 => State::Sha256(Sha256::new()),
            Self::DropboxContentHash => State::DropboxContentHash {
                blocks: Sha256::new(),
                block: Sha256::new(),
                filled: 0,
            },
            Self::QuickXor => State::QuickXor(QuickXor::default()),
        })
    }

    /// The digest of `bytes`.
    pub(crate) fn digest(self, bytes: &[u8]) -> Checksum {
        let mut digest = self.start();
        digest.update(bytes);
        digest.finish()
    }
}

/// Streaming digest of a local replica, comparable with the provider's content digest.
pub(crate) struct ContentDigest(State);

enum State {
    Sha256(Sha256),
    DropboxContentHash {
        blocks: Sha256,
        block: Sha256,
        /// Bytes of the current block already hashed.
        filled: usize,
    },
    QuickXor(QuickXor),
}

const DROPBOX_BLOCK: usize = 4 * 1024 * 1024;

impl ContentDigest {
    pub(crate) fn update(&mut self, mut bytes: &[u8]) {
        match &mut self.0 {
            State::Sha256(hash) => hash.update(bytes),
            State::DropboxContentHash {
                blocks,
                block,
                filled,
            } => {
                while !bytes.is_empty() {
                    let (head, tail) = bytes.split_at(bytes.len().min(DROPBOX_BLOCK - *filled));
                    block.update(head);
                    *filled += head.len();
                    if *filled == DROPBOX_BLOCK {
                        blocks.update(block.finalize_reset());
                        *filled = 0;
                    }
                    bytes = tail;
                }
            }
            State::QuickXor(hash) => hash.update(bytes),
        }
    }

    pub(crate) fn finish(self) -> Checksum {
        let (strategy, value) = match self.0 {
            State::Sha256(hash) => (ContentStrategy::Sha256, hex(&hash.finalize())),
            State::DropboxContentHash {
                mut blocks,
                block,
                filled,
            } => {
                if filled > 0 {
                    blocks.update(block.finalize());
                }
                (ContentStrategy::DropboxContentHash, hex(&blocks.finalize()))
            }
            State::QuickXor(hash) => (ContentStrategy::QuickXor, hex(&hash.finish())),
        };
        Checksum {
            algorithm: strategy.algorithm().into(),
            value,
        }
    }
}

/// Lowercase hexadecimal form shared by every stored digest.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// 160-bit circular XOR: every byte lands 11 bits after the previous one, and the content
/// length is XORed into the last eight bytes.
#[derive(Default)]
struct QuickXor {
    cells: [u8; 20],
    length: u64,
}

impl QuickXor {
    const BITS: u64 = 160;
    const SHIFT: u64 = 11;

    fn update(&mut self, bytes: &[u8]) {
        for byte in bytes {
            let bit = (self.length % Self::BITS * Self::SHIFT % Self::BITS) as usize;
            let spread = u16::from(*byte) << (bit % 8);
            self.cells[bit / 8] ^= spread as u8;
            self.cells[(bit / 8 + 1) % self.cells.len()] ^= (spread >> 8) as u8;
            self.length += 1;
        }
    }

    fn finish(mut self) -> [u8; 20] {
        for (cell, byte) in self.cells[12..].iter_mut().zip(self.length.to_le_bytes()) {
            *cell ^= byte;
        }
        self.cells
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference form of the published algorithm, one bit at a time.
    fn quick_xor_by_bits(bytes: &[u8]) -> String {
        let mut bits = [false; 160];
        for (index, byte) in bytes.iter().enumerate() {
            for bit in 0..8 {
                bits[(index * 11 + bit) % 160] ^= byte >> bit & 1 == 1;
            }
        }
        for (index, byte) in (bytes.len() as u64).to_le_bytes().iter().enumerate() {
            for bit in 0..8 {
                bits[96 + index * 8 + bit] ^= byte >> bit & 1 == 1;
            }
        }
        let cells: Vec<u8> = bits
            .chunks(8)
            .map(|cell| (0..8).fold(0, |value, bit| value | u8::from(cell[bit]) << bit))
            .collect();
        hex(&cells)
    }

    #[test]
    fn quick_xor_matches_the_bitwise_definition_at_any_length() {
        let content: Vec<u8> = (0..1000u32).map(|n| (n * 31 % 251) as u8).collect();
        for length in [0, 1, 2, 14, 15, 19, 20, 21, 159, 160, 161, 1000] {
            let digest = ContentStrategy::QuickXor.digest(&content[..length]);
            assert_eq!(digest.value, quick_xor_by_bits(&content[..length]));
            assert!(ContentStrategy::QuickXor.valid(&digest.value));
        }
        assert_eq!(ContentStrategy::QuickXor.digest(b"").value, "0".repeat(40));
    }

    #[test]
    fn dropbox_hash_covers_blocks_and_does_not_hash_an_empty_last_block() {
        let content = vec![7; DROPBOX_BLOCK + 3];
        let of = |parts: &[&[u8]]| {
            let mut blocks = Sha256::new();
            for part in parts {
                blocks.update(Sha256::digest(part));
            }
            hex(&blocks.finalize())
        };
        let hash = |bytes: &[u8]| ContentStrategy::DropboxContentHash.digest(bytes).value;
        assert_eq!(hash(b""), of(&[]));
        assert_eq!(hash(b"abc"), of(&[b"abc"]));
        assert_eq!(
            hash(&content[..DROPBOX_BLOCK]),
            of(&[&content[..DROPBOX_BLOCK]])
        );
        assert_eq!(
            hash(&content),
            of(&[&content[..DROPBOX_BLOCK], &content[DROPBOX_BLOCK..]])
        );
    }

    #[test]
    fn digests_do_not_depend_on_how_content_is_split() {
        let content: Vec<u8> = (0..DROPBOX_BLOCK + 70_000)
            .map(|n| (n % 253) as u8)
            .collect();
        for strategy in ContentStrategy::ALL {
            let mut split = strategy.start();
            for part in content.chunks(65_521) {
                split.update(part);
            }
            let digest = split.finish();
            assert_eq!(digest, strategy.digest(&content));
            assert_eq!(ContentStrategy::of(&digest), Some(strategy));
        }
    }

    #[test]
    fn equal_text_of_another_algorithm_is_not_a_valid_digest() {
        let text = "a".repeat(64);
        assert!(ContentStrategy::Sha256.checksum(&text).is_some());
        assert!(ContentStrategy::QuickXor.checksum(&text).is_none());
        assert!(ContentStrategy::of(&Checksum {
            algorithm: "md5".into(),
            value: text,
        })
        .is_none());
    }
}
