//! Расшифровка зашифрованных ссылок `get-file-info`.
//!
//! Официальный десктопный клиент просит `transports=encraw`: сервер отдаёт AES-128-CTR с
//! нулевым счётчиком, ключ приходит в `downloadInfo.key` шестнадцатеричной строкой. Web Crypto
//! в оригинале делает ровно то же, что здесь — `AES-CTR`, `length: 128`, `counter: [0; 16]`.

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Block};

/// Hex-ключ из `downloadInfo`. `None` — ссылка обычная, расшифровка не нужна.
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
///кусками: поток можно расшифровывать по мере загрузки, не дожидаясь всего файла.
pub struct Ctr128 {
    cipher: Aes128,
    counter: [u8; 16],
}

impl Ctr128 {
    pub fn new(key: &[u8]) -> Result<Self, String> {
        let cipher = Aes128::new_from_slice(key).map_err(|e| format!("AES-128: {e}"))?;
        Ok(Ctr128 { cipher, counter: [0u8; 16] })
    }

    /// XOR куска с очередными блоками шифротекста. Для CTR шифрование и расшифровка одинаковы.
    pub fn apply(&mut self, data: &mut [u8]) {
        for chunk in data.chunks_mut(16) {
            let mut stream = Block::from_fn(|i| self.counter[i]);
            self.cipher.encrypt_block(&mut stream);
            for (b, k) in chunk.iter_mut().zip(stream.iter()) {
                *b ^= k;
            }
            inc(&mut self.counter);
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
        // webcrypto.subtle.encrypt({name:"AES-CTR", counter:[0;16], length:128}, key=[0;16], zeros[32])
        let mut ctr = Ctr128::new(&[0u8; 16]).unwrap();
        let mut data = [0u8; 32];
        ctr.apply(&mut data);
        let got: String = data.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, "66e94bd4ef8a2c3b884cfa59ca342b2e58e2fccefa7e3061367f1d57a4e7455a");
    }

    #[test]
    fn hex_key() {
        assert_eq!(aes_key(None).unwrap(), None);
        assert_eq!(aes_key(Some("00112233445566778899aabbccddeeff")).unwrap(), Some([0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]));
        assert!(aes_key(Some("00")).is_err());
    }
}
