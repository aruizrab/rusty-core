use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use zeroize::Zeroizing;

use crate::key::{Ak, Ck, Ik, K, Mac, Op, Opc, Res};

type Block = Zeroizing<[u8; 16]>;

impl Opc {
    /// `OPc` = OP ⊕ E(OP) under K, TS 35.206 §4.1.
    #[must_use]
    pub fn derive(k: &K, op: &Op) -> Self {
        let cipher = Aes128::new(k.as_bytes().into());
        Self::from_bytes(*xor(&encrypt(&cipher, op.as_bytes()), op.as_bytes()))
    }
}

/// The Milenage functions of one subscriber, TS 35.206 §4.1.
///
/// Bit 0 of the specification is the most significant bit of the first octet.
#[derive(Clone, Debug)]
pub struct Milenage {
    cipher: Aes128,
    opc: Opc,
}

impl Milenage {
    /// Prepares the functions for a subscriber.
    #[must_use]
    pub fn new(k: &K, opc: &Opc) -> Self {
        Self {
            cipher: Aes128::new(k.as_bytes().into()),
            opc: opc.clone(),
        }
    }

    /// f1: MAC-A, which proves to the phone that the challenge is genuine.
    #[must_use]
    pub fn f1(&self, rand: &[u8; 16], sqn: [u8; 6], amf: [u8; 2]) -> Mac {
        Mac::from_bytes(part::<0, 8>(&self.out1(rand, sqn, amf)))
    }

    /// f1*: MAC-S, which authenticates a request to resynchronize.
    #[must_use]
    pub fn f1_star(&self, rand: &[u8; 16], sqn: [u8; 6], amf: [u8; 2]) -> Mac {
        Mac::from_bytes(part::<8, 8>(&self.out1(rand, sqn, amf)))
    }

    /// f2: RES, the answer to the challenge.
    #[must_use]
    pub fn f2(&self, rand: &[u8; 16]) -> Res {
        Res::from_bytes(part::<8, 8>(&self.out(rand, 0, 1)))
    }

    /// f3: CK.
    #[must_use]
    pub fn f3(&self, rand: &[u8; 16]) -> Ck {
        Ck::from_bytes(*self.out(rand, 4, 2))
    }

    /// f4: IK.
    #[must_use]
    pub fn f4(&self, rand: &[u8; 16]) -> Ik {
        Ik::from_bytes(*self.out(rand, 8, 4))
    }

    /// f5: AK for a challenge.
    #[must_use]
    pub fn f5(&self, rand: &[u8; 16]) -> Ak {
        Ak::from_bytes(part::<0, 6>(&self.out(rand, 0, 1)))
    }

    /// f5*: AK for a request to resynchronize.
    #[must_use]
    pub fn f5_star(&self, rand: &[u8; 16]) -> Ak {
        Ak::from_bytes(part::<0, 6>(&self.out(rand, 12, 8)))
    }

    /// TEMP = E(RAND ⊕ `OPc`).
    fn temp(&self, rand: &[u8; 16]) -> Block {
        encrypt(&self.cipher, &xor(rand, self.opc.as_bytes()))
    }

    /// OUT1, with r1 = 64 bits and c1 = 0.
    fn out1(&self, rand: &[u8; 16], sqn: [u8; 6], amf: [u8; 2]) -> Block {
        let mut in1 = Zeroizing::new([0; 16]);
        for half in in1.as_chunks_mut::<8>().0 {
            half[..6].copy_from_slice(&sqn);
            half[6..].copy_from_slice(&amf);
        }
        let mut block = xor(&in1, self.opc.as_bytes());
        block.rotate_left(8);
        let block = xor(&block, &self.temp(rand));
        xor(&encrypt(&self.cipher, &block), self.opc.as_bytes())
    }

    /// OUT2 to OUT5, for a rotation in octets and the last octet of the
    /// constant. The other octets of c2 to c5 are zero.
    fn out(&self, rand: &[u8; 16], rotation: usize, constant: u8) -> Block {
        let mut block = xor(&self.temp(rand), self.opc.as_bytes());
        block.rotate_left(rotation);
        block[15] ^= constant;
        xor(&encrypt(&self.cipher, &block), self.opc.as_bytes())
    }
}

fn encrypt(cipher: &Aes128, block: &[u8; 16]) -> Block {
    let mut out = Zeroizing::new(*block);
    cipher.encrypt_block((&mut *out).into());
    out
}

fn xor(a: &[u8; 16], b: &[u8; 16]) -> Block {
    Zeroizing::new(core::array::from_fn(|i| a[i] ^ b[i]))
}

/// `LEN` octets of a block from octet `START`.
fn part<const START: usize, const LEN: usize>(block: &Block) -> [u8; LEN] {
    core::array::from_fn(|i| block[START + i])
}
