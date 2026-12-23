//! Потоковая расшифровка аудиоданных AES-128-CTR.

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Block};

/// Hex-ключ расшифровки. `None` — расшифровка не нужна.
pub fn aes_key(hex: Option<&str>) -> Result<Option<[u8; 16]>, String> {
    let Some(hex) = hex.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    if hex.len() != 32 {
        return Err(format!("ключ шифрования: ждём 32 hex-символа, получено {}", hex.len()));
    }
    let mut key = [0u8; 16];
    for (i, byte) in key.iter_mut().enumerate() {
        let pair = hex.get(i * 2..i * 2 + 2).ok_or("ключ шифрования: короткая строка")?;
        *byte = u8::from_str_radix(pair, 16).map_err(|e| format!("ключ шифрования: {e}"))?;
    }
    Ok(Some(key))
}

/// AES-CTR с 128-битным счётчиком, который растёт от нуля. Состояние сохраняется между
/// кусками: поток можно расшифровывать по мере загрузки, не дожидаясь всего файла.
pub struct Ctr128 {
    cipher: Aes128,
    counter: [u8; 16],
    block: Block,
    /// Позиция в текущем 16-байтовом блоке ключевого потока; 16 — нужно вычислить следующий.
    pos: usize,
}

impl Ctr128 {
    pub fn new(key: &[u8]) -> Result<Self, String> {
        let cipher = Aes128::new_from_slice(key).map_err(|e| format!("AES-128: {e}"))?;
        Ok(Ctr128 { cipher, counter: [0u8; 16], block: Block::default(), pos: 16 })
    }

    /// Создать шифр сразу на байте `offset` потока: нужно при докачке с середины файла.
    pub fn at(key: &[u8], offset: u64) -> Result<Self, String> {
        let mut ctr = Self::new(key)?;
        let blocks = offset / 16;
        ctr.counter[8..16].copy_from_slice(&blocks.to_be_bytes());
        let pos = (offset % 16) as usize;
        if pos > 0 {
            ctr.next_block();
            ctr.pos = pos;
        }
        Ok(ctr)
    }

    fn next_block(&mut self) {
        self.block = Block::from_fn(|i| self.counter[i]);
        self.cipher.encrypt_block(&mut self.block);
        inc(&mut self.counter);
        self.pos = 0;
    }

    /// XOR куска с очередными байтами шифротекста. Куски могут быть любой длины:
    /// состояние блока сохраняется между вызовами. Для CTR шифрование и расшифровка одинаковы.
    pub fn apply(&mut self, data: &mut [u8]) {
        for b in data.iter_mut() {
            if self.pos == 16 {
                self.next_block();
            }
            *b ^= self.block[self.pos];
            self.pos += 1;
        }
    }
}

/// Web Crypto увеличивает весь 128-битный счётчик как обычное big-endian число.
fn inc(counter: &mut [u8; 16]) {
    for b in counter.iter_mut().rev() {
        let (next, carry) = b.overflowing_add(1);
        *b = next;
        if !carry {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_ctr_zero_key_counter() {
        let mut ctr = Ctr128::new(&[0u8; 16]).unwrap();
        let mut data = [0u8; 32];
        ctr.apply(&mut data);
        let got: String = data.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, "66e94bd4ef8a2c3b884cfa59ca342b2e58e2fccefa7e3061367f1d57a4e7455a");
    }

    #[test]
    fn aes_ctr_arbitrary_chunks() {
        let mut whole = Ctr128::new(&[0u8; 16]).unwrap();
        let mut expected = [0u8; 64];
        whole.apply(&mut expected);

        let mut split = Ctr128::new(&[0u8; 16]).unwrap();
        let mut got = [0u8; 64];
        for (at, len) in [(0, 7), (7, 23), (30, 1), (31, 33)] {
            split.apply(&mut got[at..at + len]);
        }
        assert_eq!(got, expected);
    }

    #[test]
    fn aes_ctr_at_matches_continuous_stream() {
        let mut whole = Ctr128::new(&[0u8; 16]).unwrap();
        let mut expected = [0u8; 100];
        whole.apply(&mut expected);
        for offset in [0, 1, 15, 16, 17, 31, 32, 63, 99] {
            let mut from = Ctr128::at(&[0u8; 16], offset).unwrap();
            let mut rest = vec![0u8; (100 - offset) as usize];
            from.apply(&mut rest);
            assert_eq!(rest, &expected[offset as usize..], "offset {offset}");
        }
    }

    #[test]
    fn hex_key() {
        assert_eq!(aes_key(None).unwrap(), None);
        assert_eq!(aes_key(Some("00112233445566778899aabbccddeeff")).unwrap(), Some([0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]));
        assert!(aes_key(Some("00")).is_err());
    }
}
