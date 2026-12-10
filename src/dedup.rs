//! Remove mensagens repetidas (o TikTok reenvia mensagens; o histórico inicial
//! e o WebSocket se sobrepõem; reconexões repetem mensagens).

use std::collections::{HashSet, VecDeque};

/// Conjunto de tamanho fixo com os IDs vistos mais recentemente.
#[derive(Debug)]
pub struct Dedup {
    set: HashSet<u64>,
    order: VecDeque<u64>,
    cap: usize,
}

impl Dedup {
    pub fn new(cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            set: HashSet::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
            cap,
        }
    }

    /// Retorna `true` se o ID é novo (e passa a lembrar dele).
    /// O ID 0 significa "sem ID" e sempre passa.
    pub fn insert(&mut self, id: u64) -> bool {
        if id == 0 {
            return true;
        }
        if !self.set.insert(id) {
            return false;
        }
        if self.order.len() == self.cap {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        self.order.push_back(id);
        true
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}
