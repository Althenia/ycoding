use std::{
    borrow::Borrow,
    fmt,
    iter::FusedIterator,
    ops::{Bound, RangeBounds},
    sync::Arc,
};

const B: usize = 16;
const MIN_KEYS: usize = B - 1;
const MAX_KEYS: usize = 2 * B - 1;

type Cursor<'a, K, V> = Vec<(&'a Node<K, V>, usize)>;

#[derive(Clone)]
struct Node<K, V> {
    span: usize,
    keys: Vec<K>,
    vals: Vec<V>,
    children: Vec<Arc<Node<K, V>>>,
}

impl<K, V> Node<K, V> {
    fn is_leaf(&self) -> bool {
        self.children.is_empty()
    }

    fn recount(&mut self) {
        self.span = self.keys.len() + self.children.iter().map(|child| child.span).sum::<usize>();
    }

    fn split(&mut self) -> (K, V, Arc<Self>) {
        let mid = B;
        let right_keys = self.keys.split_off(mid + 1);
        let right_vals = self.vals.split_off(mid + 1);
        let right_children = if self.is_leaf() {
            Vec::new()
        } else {
            self.children.split_off(mid + 1)
        };
        let median_key = self.keys.pop().expect("split median key");
        let median_val = self.vals.pop().expect("split median val");
        self.recount();
        let right = Arc::new(Self {
            span: right_keys.len() + right_children.iter().map(|child| child.span).sum::<usize>(),
            keys: right_keys,
            vals: right_vals,
            children: right_children,
        });
        (median_key, median_val, right)
    }
}

enum InsertOutcome<K, V> {
    Replaced(V),
    Inserted,
    Split {
        median_key: K,
        median_val: V,
        right: Arc<Node<K, V>>,
    },
}

pub struct CowBTreeMap<K, V> {
    root: Option<Arc<Node<K, V>>>,
    len: usize,
}

impl<K, V> Clone for CowBTreeMap<K, V> {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            len: self.len,
        }
    }
}

impl<K, V> Default for CowBTreeMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for CowBTreeMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for CowBTreeMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.iter().eq(other.iter())
    }
}

impl<K: Eq, V: Eq> Eq for CowBTreeMap<K, V> {}

impl<K, V> CowBTreeMap<K, V> {
    pub const fn new() -> Self {
        Self { root: None, len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.root = None;
        self.len = 0;
    }

    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let mut node = self.root.as_deref()?;
        loop {
            match node.keys.binary_search_by(|k| k.borrow().cmp(key)) {
                Ok(idx) => return Some(&node.vals[idx]),
                Err(idx) => {
                    if node.is_leaf() {
                        return None;
                    }
                    node = &node.children[idx];
                }
            }
        }
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.get(key).is_some()
    }

    pub fn first_key_value(&self) -> Option<(&K, &V)> {
        let mut node = self.root.as_deref()?;
        while !node.is_leaf() {
            node = &node.children[0];
        }
        Some((&node.keys[0], &node.vals[0]))
    }

    pub fn last_key_value(&self) -> Option<(&K, &V)> {
        let mut node = self.root.as_deref()?;
        while !node.is_leaf() {
            node = &node.children[node.children.len() - 1];
        }
        let last = node.keys.len() - 1;
        Some((&node.keys[last], &node.vals[last]))
    }

    pub fn iter(&self) -> Iter<'_, K, V> {
        Iter::new(self.root.as_deref(), self.len)
    }

    pub(crate) fn iter_from_offset(&self, mut offset: usize) -> Iter<'_, K, V> {
        if offset >= self.len {
            return Iter::new(None, 0);
        }
        let remaining = self.len - offset;
        let mut front = Vec::new();
        let mut node = self.root.as_deref().expect("nonempty tree");
        'descend: loop {
            if node.is_leaf() {
                front.push((node, offset));
                break;
            }
            for (i, child) in node.children.iter().enumerate() {
                if offset < child.span {
                    front.push((node, i));
                    node = child;
                    continue 'descend;
                }
                if offset == child.span {
                    front.push((node, i));
                    break 'descend;
                }
                offset -= child.span + 1;
            }
            unreachable!("offset is inside subtree");
        }
        Iter {
            front,
            back: seek_rightmost(self.root.as_deref().expect("nonempty tree")),
            remaining,
        }
    }

    pub fn keys(&self) -> Keys<'_, K, V> {
        Keys { inner: self.iter() }
    }

    pub fn values(&self) -> Values<'_, K, V> {
        Values { inner: self.iter() }
    }

    pub fn range<Q, R>(&self, range: R) -> Range<'_, K, V>
    where
        K: Borrow<Q> + Ord,
        Q: Ord + ?Sized,
        R: RangeBounds<Q>,
    {
        Range::new(self.root.as_deref(), range.start_bound(), range.end_bound())
    }
}

impl<K: Ord + Clone, V: Clone> CowBTreeMap<K, V> {
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        let Some(root) = self.root.as_mut() else {
            self.root = Some(Arc::new(Node {
                span: 1,
                keys: vec![key],
                vals: vec![value],
                children: Vec::new(),
            }));
            self.len = 1;
            return None;
        };
        match insert_node(root, key, value) {
            InsertOutcome::Replaced(old) => Some(old),
            InsertOutcome::Inserted => {
                self.len += 1;
                None
            }
            InsertOutcome::Split {
                median_key,
                median_val,
                right,
            } => {
                let left = self.root.take().expect("root exists");
                self.root = Some(Arc::new(Node {
                    span: self.len + 1,
                    keys: vec![median_key],
                    vals: vec![median_val],
                    children: vec![left, right],
                }));
                self.len += 1;
                None
            }
        }
    }

    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        if !self.contains_key(key) {
            return None;
        }
        let removed = remove_node(self.root.as_mut()?, key);
        if removed.is_some() {
            self.len -= 1;
            if let Some(root) = self.root.as_ref()
                && root.keys.is_empty()
            {
                self.root = if root.is_leaf() {
                    None
                } else {
                    Some(Arc::clone(&root.children[0]))
                };
            }
        }
        removed
    }

    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        if !self.contains_key(key) {
            return None;
        }
        get_mut_node(self.root.as_mut()?, key)
    }
}

impl<'a, K, V> IntoIterator for &'a CowBTreeMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<K: Ord + Clone, V: Clone> FromIterator<(K, V)> for CowBTreeMap<K, V> {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut map = Self::new();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}

fn get_mut_node<'a, K, V, Q>(node: &'a mut Arc<Node<K, V>>, key: &Q) -> Option<&'a mut V>
where
    K: Clone + Borrow<Q>,
    V: Clone,
    Q: Ord + ?Sized,
{
    let n = Arc::make_mut(node);
    match n.keys.binary_search_by(|k| k.borrow().cmp(key)) {
        Ok(idx) => Some(&mut n.vals[idx]),
        Err(idx) => {
            if n.is_leaf() {
                None
            } else {
                get_mut_node(&mut n.children[idx], key)
            }
        }
    }
}

fn insert_node<K: Ord + Clone, V: Clone>(
    node: &mut Arc<Node<K, V>>,
    key: K,
    val: V,
) -> InsertOutcome<K, V> {
    let n = Arc::make_mut(node);
    match n.keys.binary_search(&key) {
        Ok(idx) => InsertOutcome::Replaced(std::mem::replace(&mut n.vals[idx], val)),
        Err(idx) => {
            if n.is_leaf() {
                n.span += 1;
                n.keys.insert(idx, key);
                n.vals.insert(idx, val);
                if n.keys.len() > MAX_KEYS {
                    let (median_key, median_val, right) = n.split();
                    InsertOutcome::Split {
                        median_key,
                        median_val,
                        right,
                    }
                } else {
                    InsertOutcome::Inserted
                }
            } else {
                match insert_node(&mut n.children[idx], key, val) {
                    InsertOutcome::Replaced(old) => InsertOutcome::Replaced(old),
                    InsertOutcome::Inserted => {
                        n.span += 1;
                        InsertOutcome::Inserted
                    }
                    InsertOutcome::Split {
                        median_key,
                        median_val,
                        right,
                    } => {
                        n.span += 1;
                        n.keys.insert(idx, median_key);
                        n.vals.insert(idx, median_val);
                        n.children.insert(idx + 1, right);
                        if n.keys.len() > MAX_KEYS {
                            let (median_key, median_val, right) = n.split();
                            InsertOutcome::Split {
                                median_key,
                                median_val,
                                right,
                            }
                        } else {
                            InsertOutcome::Inserted
                        }
                    }
                }
            }
        }
    }
}

fn remove_node<K, V, Q>(node: &mut Arc<Node<K, V>>, key: &Q) -> Option<V>
where
    K: Ord + Clone + Borrow<Q>,
    V: Clone,
    Q: Ord + ?Sized,
{
    let n = Arc::make_mut(node);
    match n.keys.binary_search_by(|k| k.borrow().cmp(key)) {
        Ok(idx) => {
            if n.is_leaf() {
                n.span -= 1;
                n.keys.remove(idx);
                Some(n.vals.remove(idx))
            } else {
                n.span -= 1;
                let (pred_k, pred_v) = remove_max(&mut n.children[idx]);
                n.keys[idx] = pred_k;
                let old_val = std::mem::replace(&mut n.vals[idx], pred_v);
                if n.children[idx].keys.len() < MIN_KEYS {
                    rebalance_child(n, idx);
                }
                Some(old_val)
            }
        }
        Err(idx) => {
            if n.is_leaf() {
                return None;
            }
            let removed = remove_node(&mut n.children[idx], key);
            if removed.is_some() {
                n.span -= 1;
            }
            if removed.is_some() && n.children[idx].keys.len() < MIN_KEYS {
                rebalance_child(n, idx);
            }
            removed
        }
    }
}

fn remove_max<K: Clone, V: Clone>(node: &mut Arc<Node<K, V>>) -> (K, V) {
    let n = Arc::make_mut(node);
    n.span -= 1;
    if n.is_leaf() {
        let k = n.keys.pop().expect("leaf has keys");
        let v = n.vals.pop().expect("leaf has vals");
        (k, v)
    } else {
        let last_idx = n.children.len() - 1;
        let pair = remove_max(&mut n.children[last_idx]);
        if n.children[last_idx].keys.len() < MIN_KEYS {
            rebalance_child(n, last_idx);
        }
        pair
    }
}

fn rebalance_child<K: Clone, V: Clone>(parent: &mut Node<K, V>, idx: usize) {
    if idx > 0 && parent.children[idx - 1].keys.len() > MIN_KEYS {
        let left = Arc::make_mut(&mut parent.children[idx - 1]);
        let lk = left.keys.pop().expect("left sibling key");
        let lv = left.vals.pop().expect("left sibling val");
        let lchild = (!left.is_leaf()).then(|| left.children.pop().expect("left sibling child"));

        left.recount();
        let pk = std::mem::replace(&mut parent.keys[idx - 1], lk);
        let pv = std::mem::replace(&mut parent.vals[idx - 1], lv);

        let child = Arc::make_mut(&mut parent.children[idx]);
        child.keys.insert(0, pk);
        child.vals.insert(0, pv);
        if let Some(lc) = lchild {
            child.children.insert(0, lc);
        }
        child.recount();
        return;
    }

    if idx + 1 < parent.children.len() && parent.children[idx + 1].keys.len() > MIN_KEYS {
        let right = Arc::make_mut(&mut parent.children[idx + 1]);
        let rk = right.keys.remove(0);
        let rv = right.vals.remove(0);
        let rchild = (!right.is_leaf()).then(|| right.children.remove(0));

        right.recount();
        let pk = std::mem::replace(&mut parent.keys[idx], rk);
        let pv = std::mem::replace(&mut parent.vals[idx], rv);

        let child = Arc::make_mut(&mut parent.children[idx]);
        child.keys.push(pk);
        child.vals.push(pv);
        if let Some(rc) = rchild {
            child.children.push(rc);
        }
        child.recount();
        return;
    }

    let left_idx = if idx > 0 { idx - 1 } else { idx };
    let sep_k = parent.keys.remove(left_idx);
    let sep_v = parent.vals.remove(left_idx);
    let right_arc = parent.children.remove(left_idx + 1);
    let left = Arc::make_mut(&mut parent.children[left_idx]);
    left.span += 1 + right_arc.span;
    left.keys.push(sep_k);
    left.vals.push(sep_v);
    match Arc::try_unwrap(right_arc) {
        Ok(mut right) => {
            left.keys.append(&mut right.keys);
            left.vals.append(&mut right.vals);
            left.children.append(&mut right.children);
        }
        Err(right_arc) => {
            left.keys.extend_from_slice(&right_arc.keys);
            left.vals.extend_from_slice(&right_arc.vals);
            left.children.extend_from_slice(&right_arc.children);
        }
    }
}

fn seek_leftmost<K, V>(root: &Node<K, V>) -> Cursor<'_, K, V> {
    let mut stack = Vec::new();
    let mut node = root;
    loop {
        if node.is_leaf() {
            if !node.keys.is_empty() {
                stack.push((node, 0));
            }
            break;
        }
        stack.push((node, 0));
        node = &node.children[0];
    }
    stack
}

fn seek_rightmost<K, V>(root: &Node<K, V>) -> Cursor<'_, K, V> {
    let mut stack = Vec::new();
    let mut node = root;
    loop {
        if node.is_leaf() {
            if !node.keys.is_empty() {
                stack.push((node, node.keys.len() - 1));
            }
            break;
        }
        let last_child = node.children.len() - 1;
        stack.push((node, last_child));
        node = &node.children[last_child];
    }
    stack
}

fn pop_to_next_ancestor<K, V>(stack: &mut Cursor<'_, K, V>) {
    while let Some(&(node, child_idx)) = stack.last() {
        if child_idx < node.keys.len() {
            return;
        }
        stack.pop();
    }
}

fn pop_to_prev_ancestor<K, V>(stack: &mut Cursor<'_, K, V>) {
    while let Some(&(_node, child_idx)) = stack.last() {
        if child_idx > 0 {
            stack.last_mut().expect("stack non-empty").1 = child_idx - 1;
            return;
        }
        stack.pop();
    }
}

fn step_front<K, V>(front: &mut Cursor<'_, K, V>) {
    let Some(&(node, idx)) = front.last() else {
        return;
    };
    if node.is_leaf() {
        if idx + 1 < node.keys.len() {
            front.last_mut().expect("front non-empty").1 = idx + 1;
        } else {
            front.pop();
            pop_to_next_ancestor(front);
        }
    } else {
        front.last_mut().expect("front non-empty").1 = idx + 1;
        let mut cur = &node.children[idx + 1];
        while !cur.is_leaf() {
            front.push((cur, 0));
            cur = &cur.children[0];
        }
        front.push((cur, 0));
    }
}

fn step_back<K, V>(back: &mut Cursor<'_, K, V>) {
    let Some(&(node, idx)) = back.last() else {
        return;
    };
    if node.is_leaf() {
        if idx > 0 {
            back.last_mut().expect("back non-empty").1 = idx - 1;
        } else {
            back.pop();
            pop_to_prev_ancestor(back);
        }
    } else {
        let mut cur = &node.children[idx];
        while !cur.is_leaf() {
            let last_child = cur.children.len() - 1;
            back.push((cur, last_child));
            cur = &cur.children[last_child];
        }
        back.push((cur, cur.keys.len() - 1));
    }
}

fn seek_lower<'a, K, V, Q>(root: &'a Node<K, V>, lower: Bound<&Q>) -> Cursor<'a, K, V>
where
    K: Borrow<Q>,
    Q: Ord + ?Sized,
{
    match lower {
        Bound::Unbounded => seek_leftmost(root),
        Bound::Included(lo) => {
            let mut stack = Vec::new();
            let mut node = root;
            loop {
                match node.keys.binary_search_by(|k| k.borrow().cmp(lo)) {
                    Ok(idx) => {
                        stack.push((node, idx));
                        break;
                    }
                    Err(idx) => {
                        if node.is_leaf() {
                            if idx < node.keys.len() {
                                stack.push((node, idx));
                            } else {
                                pop_to_next_ancestor(&mut stack);
                            }
                            break;
                        }
                        stack.push((node, idx));
                        node = &node.children[idx];
                    }
                }
            }
            stack
        }
        Bound::Excluded(lo) => {
            let mut stack = Vec::new();
            let mut node = root;
            loop {
                match node.keys.binary_search_by(|k| k.borrow().cmp(lo)) {
                    Ok(idx) => {
                        if node.is_leaf() {
                            if idx + 1 < node.keys.len() {
                                stack.push((node, idx + 1));
                            } else {
                                pop_to_next_ancestor(&mut stack);
                            }
                        } else {
                            stack.push((node, idx + 1));
                            let mut cur = &node.children[idx + 1];
                            while !cur.is_leaf() {
                                stack.push((cur, 0));
                                cur = &cur.children[0];
                            }
                            stack.push((cur, 0));
                        }
                        break;
                    }
                    Err(idx) => {
                        if node.is_leaf() {
                            if idx < node.keys.len() {
                                stack.push((node, idx));
                            } else {
                                pop_to_next_ancestor(&mut stack);
                            }
                            break;
                        }
                        stack.push((node, idx));
                        node = &node.children[idx];
                    }
                }
            }
            stack
        }
    }
}

fn seek_upper<'a, K, V, Q>(root: &'a Node<K, V>, upper: Bound<&Q>) -> Cursor<'a, K, V>
where
    K: Borrow<Q>,
    Q: Ord + ?Sized,
{
    match upper {
        Bound::Unbounded => seek_rightmost(root),
        Bound::Included(hi) => {
            let mut stack = Vec::new();
            let mut node = root;
            loop {
                match node.keys.binary_search_by(|k| k.borrow().cmp(hi)) {
                    Ok(idx) => {
                        stack.push((node, idx));
                        break;
                    }
                    Err(idx) => {
                        if node.is_leaf() {
                            if idx > 0 {
                                stack.push((node, idx - 1));
                            } else {
                                pop_to_prev_ancestor(&mut stack);
                            }
                            break;
                        }
                        stack.push((node, idx));
                        node = &node.children[idx];
                    }
                }
            }
            stack
        }
        Bound::Excluded(hi) => {
            let mut stack = Vec::new();
            let mut node = root;
            loop {
                match node.keys.binary_search_by(|k| k.borrow().cmp(hi)) {
                    Ok(idx) => {
                        if node.is_leaf() {
                            if idx > 0 {
                                stack.push((node, idx - 1));
                            } else {
                                pop_to_prev_ancestor(&mut stack);
                            }
                        } else {
                            stack.push((node, idx));
                            let mut cur = &node.children[idx];
                            while !cur.is_leaf() {
                                let last_child = cur.children.len() - 1;
                                stack.push((cur, last_child));
                                cur = &cur.children[last_child];
                            }
                            stack.push((cur, cur.keys.len() - 1));
                        }
                        break;
                    }
                    Err(idx) => {
                        if node.is_leaf() {
                            if idx > 0 {
                                stack.push((node, idx - 1));
                            } else {
                                pop_to_prev_ancestor(&mut stack);
                            }
                            break;
                        }
                        stack.push((node, idx));
                        node = &node.children[idx];
                    }
                }
            }
            stack
        }
    }
}

pub struct Iter<'a, K, V> {
    front: Cursor<'a, K, V>,
    back: Cursor<'a, K, V>,
    remaining: usize,
}

impl<'a, K, V> Iter<'a, K, V> {
    fn new(root: Option<&'a Node<K, V>>, len: usize) -> Self {
        match root {
            Some(root) if len > 0 => Self {
                front: seek_leftmost(root),
                back: seek_rightmost(root),
                remaining: len,
            },
            _ => Self {
                front: Vec::new(),
                back: Vec::new(),
                remaining: 0,
            },
        }
    }
}

impl<'a, K, V> Iterator for Iter<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let &(node, idx) = self.front.last()?;
        let item = (&node.keys[idx], &node.vals[idx]);
        self.remaining -= 1;
        if self.remaining == 0 {
            self.front.clear();
            self.back.clear();
        } else {
            step_front(&mut self.front);
        }
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl<K, V> DoubleEndedIterator for Iter<'_, K, V> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let &(node, idx) = self.back.last()?;
        let item = (&node.keys[idx], &node.vals[idx]);
        self.remaining -= 1;
        if self.remaining == 0 {
            self.front.clear();
            self.back.clear();
        } else {
            step_back(&mut self.back);
        }
        Some(item)
    }
}

impl<K, V> ExactSizeIterator for Iter<'_, K, V> {}
impl<K, V> FusedIterator for Iter<'_, K, V> {}

pub struct Keys<'a, K, V> {
    inner: Iter<'a, K, V>,
}

impl<'a, K, V> Iterator for Keys<'a, K, V> {
    type Item = &'a K;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|(k, _)| k)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<K, V> DoubleEndedIterator for Keys<'_, K, V> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner.next_back().map(|(k, _)| k)
    }
}

impl<K, V> ExactSizeIterator for Keys<'_, K, V> {}
impl<K, V> FusedIterator for Keys<'_, K, V> {}

pub struct Values<'a, K, V> {
    inner: Iter<'a, K, V>,
}

impl<'a, K, V> Iterator for Values<'a, K, V> {
    type Item = &'a V;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|(_, v)| v)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<K, V> DoubleEndedIterator for Values<'_, K, V> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner.next_back().map(|(_, v)| v)
    }
}

impl<K, V> ExactSizeIterator for Values<'_, K, V> {}
impl<K, V> FusedIterator for Values<'_, K, V> {}

pub struct Range<'a, K, V> {
    front: Cursor<'a, K, V>,
    back: Cursor<'a, K, V>,
}

impl<'a, K, V> Range<'a, K, V> {
    fn new<Q>(root: Option<&'a Node<K, V>>, lower: Bound<&Q>, upper: Bound<&Q>) -> Self
    where
        K: Borrow<Q> + Ord,
        Q: Ord + ?Sized,
    {
        let Some(root) = root else {
            return Self {
                front: Vec::new(),
                back: Vec::new(),
            };
        };
        let mut front = seek_lower(root, lower);
        let mut back = seek_upper(root, upper);
        match (front.last(), back.last()) {
            (Some(&(fn_, fi)), Some(&(bn, bi))) if fn_.keys[fi] <= bn.keys[bi] => {}
            _ => {
                front.clear();
                back.clear();
            }
        }
        Self { front, back }
    }
}

impl<'a, K, V> Iterator for Range<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        let &(node, idx) = self.front.last()?;
        let item = (&node.keys[idx], &node.vals[idx]);
        let done = self
            .back
            .last()
            .is_some_and(|&(b_node, b_idx)| std::ptr::eq(node, b_node) && idx == b_idx);
        if done {
            self.front.clear();
            self.back.clear();
        } else {
            step_front(&mut self.front);
        }
        Some(item)
    }
}

impl<K, V> DoubleEndedIterator for Range<'_, K, V> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let &(node, idx) = self.back.last()?;
        let item = (&node.keys[idx], &node.vals[idx]);
        let done = self
            .front
            .last()
            .is_some_and(|&(f_node, f_idx)| std::ptr::eq(node, f_node) && idx == f_idx);
        if done {
            self.front.clear();
            self.back.clear();
        } else {
            step_back(&mut self.back);
        }
        Some(item)
    }
}

impl<K, V> FusedIterator for Range<'_, K, V> {}

pub struct CowBTreeSet<K> {
    map: CowBTreeMap<K, ()>,
}

impl<K> Clone for CowBTreeSet<K> {
    fn clone(&self) -> Self {
        Self {
            map: self.map.clone(),
        }
    }
}

impl<K> Default for CowBTreeSet<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: fmt::Debug> fmt::Debug for CowBTreeSet<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl<K: PartialEq> PartialEq for CowBTreeSet<K> {
    fn eq(&self, other: &Self) -> bool {
        self.map == other.map
    }
}

impl<K: Eq> Eq for CowBTreeSet<K> {}

impl<K> CowBTreeSet<K> {
    pub const fn new() -> Self {
        Self {
            map: CowBTreeMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    pub fn contains<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.map.contains_key(key)
    }

    pub fn first(&self) -> Option<&K> {
        self.map.first_key_value().map(|(k, _)| k)
    }

    pub fn last(&self) -> Option<&K> {
        self.map.last_key_value().map(|(k, _)| k)
    }

    pub fn iter(&self) -> SetIter<'_, K> {
        SetIter {
            inner: self.map.keys(),
        }
    }

    pub fn range<Q, R>(&self, range: R) -> SetRange<'_, K>
    where
        K: Borrow<Q> + Ord,
        Q: Ord + ?Sized,
        R: RangeBounds<Q>,
    {
        SetRange {
            inner: self.map.range(range),
        }
    }
}

impl<K: Ord + Clone> CowBTreeSet<K> {
    pub fn insert(&mut self, key: K) -> bool {
        self.map.insert(key, ()).is_none()
    }

    pub fn remove<Q>(&mut self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.map.remove(key).is_some()
    }
}

impl<'a, K> IntoIterator for &'a CowBTreeSet<K> {
    type Item = &'a K;
    type IntoIter = SetIter<'a, K>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<K: Ord + Clone> FromIterator<K> for CowBTreeSet<K> {
    fn from_iter<T: IntoIterator<Item = K>>(iter: T) -> Self {
        let mut set = Self::new();
        for key in iter {
            set.insert(key);
        }
        set
    }
}

pub struct SetIter<'a, K> {
    inner: Keys<'a, K, ()>,
}

impl<'a, K> Iterator for SetIter<'a, K> {
    type Item = &'a K;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<K> DoubleEndedIterator for SetIter<'_, K> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner.next_back()
    }
}

impl<K> ExactSizeIterator for SetIter<'_, K> {}
impl<K> FusedIterator for SetIter<'_, K> {}

pub struct SetRange<'a, K> {
    inner: Range<'a, K, ()>,
}

impl<'a, K> Iterator for SetRange<'a, K> {
    type Item = &'a K;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|(k, _)| k)
    }
}

impl<K> DoubleEndedIterator for SetRange<'_, K> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner.next_back().map(|(k, _)| k)
    }
}

impl<K> FusedIterator for SetRange<'_, K> {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashSet};

    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn gen_range(&mut self, upper: u64) -> u64 {
            self.next_u64() % upper
        }
    }

    fn verify_invariants<K: Ord + fmt::Debug, V>(map: &CowBTreeMap<K, V>) {
        match &map.root {
            None => assert_eq!(map.len, 0),
            Some(root) => {
                let (count, _) = verify_node(root, true, None, None);
                assert_eq!(count, map.len);
            }
        }
    }

    fn verify_node<'a, K: Ord + fmt::Debug, V>(
        node: &'a Node<K, V>,
        is_root: bool,
        min_bound: Option<&'a K>,
        max_bound: Option<&'a K>,
    ) -> (usize, usize) {
        assert_eq!(node.keys.len(), node.vals.len());
        assert!(node.keys.len() <= MAX_KEYS);
        if is_root {
            assert!(!node.keys.is_empty());
        } else {
            assert!(node.keys.len() >= MIN_KEYS);
        }
        for pair in node.keys.windows(2) {
            assert!(pair[0] < pair[1]);
        }
        if let Some(lo) = min_bound {
            assert!(&node.keys[0] > lo);
        }
        if let Some(hi) = max_bound {
            assert!(&node.keys[node.keys.len() - 1] < hi);
        }
        if node.is_leaf() {
            assert_eq!(node.span, node.keys.len());
            return (node.keys.len(), 1);
        }
        assert_eq!(node.children.len(), node.keys.len() + 1);
        let mut total = node.keys.len();
        let mut expected_height = None;
        for (i, child) in node.children.iter().enumerate() {
            let child_min = if i == 0 {
                min_bound
            } else {
                Some(&node.keys[i - 1])
            };
            let child_max = if i == node.keys.len() {
                max_bound
            } else {
                Some(&node.keys[i])
            };
            let (child_count, child_height) = verify_node(child, false, child_min, child_max);
            total += child_count;
            match expected_height {
                None => expected_height = Some(child_height),
                Some(h) => assert_eq!(h, child_height),
            }
        }
        assert_eq!(node.span, total);
        (total, expected_height.unwrap() + 1)
    }

    fn collect_node_ptrs<K, V>(node: &Arc<Node<K, V>>, out: &mut HashSet<usize>) {
        out.insert(Arc::as_ptr(node) as usize);
        for child in &node.children {
            collect_node_ptrs(child, out);
        }
    }

    #[test]
    fn random_ops_match_std_btree_map_and_preserve_invariants() {
        let mut rng = Rng(0xDEAD_BEEF_CAFE_BABEu64);
        let mut cow = CowBTreeMap::<i32, i32>::new();
        let mut std_map = BTreeMap::<i32, i32>::new();

        for step in 0_usize..8_000 {
            let op = rng.gen_range(10);
            let key = rng.gen_range(1_200) as i32;
            match op {
                0..=5 => {
                    let val = step as i32;
                    assert_eq!(cow.insert(key, val), std_map.insert(key, val));
                }
                6..=7 => {
                    assert_eq!(cow.remove(&key), std_map.remove(&key));
                }
                8 => {
                    let delta = (step as i32) * 3;
                    let cow_entry = cow.get_mut(&key);
                    let std_entry = std_map.get_mut(&key);
                    assert_eq!(cow_entry.is_some(), std_entry.is_some());
                    if let (Some(c), Some(s)) = (cow_entry, std_entry) {
                        *c = delta;
                        *s = delta;
                    }
                }
                _ => {
                    assert_eq!(cow.get(&key), std_map.get(&key));
                }
            }
            assert_eq!(cow.len(), std_map.len());
            if step.is_multiple_of(200) {
                verify_invariants(&cow);
                let cow_items: Vec<_> = cow.iter().map(|(&k, &v)| (k, v)).collect();
                let std_items: Vec<_> = std_map.iter().map(|(&k, &v)| (k, v)).collect();
                assert_eq!(cow_items, std_items);
                for offset in [
                    0,
                    cow.len() / 2,
                    cow.len().saturating_sub(2),
                    cow.len(),
                    usize::MAX,
                ] {
                    assert!(
                        cow.iter_from_offset(offset)
                            .take(5)
                            .eq(std_map.iter().skip(offset).take(5))
                    );
                }
                let cow_rev: Vec<_> = cow.iter().rev().map(|(&k, &v)| (k, v)).collect();
                let std_rev: Vec<_> = std_map.iter().rev().map(|(&k, &v)| (k, v)).collect();
                assert_eq!(cow_rev, std_rev);
            }
        }
        verify_invariants(&cow);

        for _ in 0..300 {
            let a = rng.gen_range(1_300) as i32 - 50;
            let b = rng.gen_range(1_300) as i32 - 50;
            let lo = match rng.gen_range(3) {
                0 => Bound::Unbounded,
                1 => Bound::Included(a),
                _ => Bound::Excluded(a),
            };
            let hi = match rng.gen_range(3) {
                0 => Bound::Unbounded,
                1 => Bound::Included(b),
                _ => Bound::Excluded(b),
            };
            let cow_fwd: Vec<_> = cow.range((lo, hi)).map(|(&k, &v)| (k, v)).collect();
            let cow_rev: Vec<_> = cow.range((lo, hi)).rev().map(|(&k, &v)| (k, v)).collect();

            let expected: Vec<_> = std_map
                .iter()
                .filter(|&(&k, _)| {
                    let lo_ok = match lo {
                        Bound::Unbounded => true,
                        Bound::Included(x) => k >= x,
                        Bound::Excluded(x) => k > x,
                    };
                    let hi_ok = match hi {
                        Bound::Unbounded => true,
                        Bound::Included(x) => k <= x,
                        Bound::Excluded(x) => k < x,
                    };
                    lo_ok && hi_ok
                })
                .map(|(&k, &v)| (k, v))
                .collect();
            assert_eq!(cow_fwd, expected);
            let mut expected_rev = expected.clone();
            expected_rev.reverse();
            assert_eq!(cow_rev, expected_rev);

            let mut it = cow.range((lo, hi));
            let mut front = Vec::new();
            let mut back = Vec::new();
            let mut take_front = true;
            loop {
                let item = if take_front {
                    it.next()
                } else {
                    it.next_back()
                };
                match item {
                    Some((&k, &v)) => {
                        if take_front {
                            front.push((k, v));
                        } else {
                            back.push((k, v));
                        }
                    }
                    None => break,
                }
                take_front = !take_front;
            }
            back.reverse();
            front.extend(back);
            assert_eq!(front, expected);
        }

        let all_keys: Vec<_> = std_map.keys().copied().collect();
        for k in all_keys {
            assert_eq!(cow.remove(&k), std_map.remove(&k));
        }
        assert!(cow.is_empty());
        verify_invariants(&cow);
    }

    #[test]
    fn structural_sharing_copies_only_root_to_leaf_path() {
        let mut base = CowBTreeMap::<u32, u32>::new();
        for i in 0..4_000_u32 {
            base.insert(i, i * 10);
        }
        verify_invariants(&base);

        let mut no_op = base.clone();
        assert!(no_op.get_mut(&999_999).is_none());
        assert!(no_op.remove(&999_999).is_none());
        assert!(Arc::ptr_eq(
            base.root.as_ref().unwrap(),
            no_op.root.as_ref().unwrap()
        ));

        let mut updated = base.clone();
        assert_eq!(updated.insert(1_234, 42), Some(12_340));
        assert_eq!(base.get(&1_234), Some(&12_340));
        assert_eq!(updated.get(&1_234), Some(&42));

        let mut base_ptrs = HashSet::new();
        let mut updated_ptrs = HashSet::new();
        collect_node_ptrs(base.root.as_ref().unwrap(), &mut base_ptrs);
        collect_node_ptrs(updated.root.as_ref().unwrap(), &mut updated_ptrs);

        let copied = updated_ptrs.difference(&base_ptrs).count();
        assert!(base_ptrs.len() > 100);
        assert!(copied <= 4, "expected <=4 copied path nodes, got {copied}");
    }

    #[test]
    fn cow_btree_set_range_and_rev() {
        let mut set = CowBTreeSet::new();
        for i in 0..500_i32 {
            assert!(set.insert(i * 2));
        }
        assert!(!set.insert(10));
        let snap = set.clone();
        assert!(set.remove(&10));
        assert!(snap.contains(&10));
        assert!(!set.contains(&10));

        let slice: Vec<_> = snap
            .range((Bound::Included(10), Bound::Excluded(20)))
            .copied()
            .collect();
        assert_eq!(slice, vec![10, 12, 14, 16, 18]);
        let slice_rev: Vec<_> = snap
            .range((Bound::Included(10), Bound::Excluded(20)))
            .rev()
            .copied()
            .collect();
        assert_eq!(slice_rev, vec![18, 16, 14, 12, 10]);
        assert!(
            snap.range((Bound::Excluded(10), Bound::Included(10)))
                .next()
                .is_none()
        );
        assert!(
            snap.range((Bound::Included(11), Bound::Included(11)))
                .next()
                .is_none()
        );
    }
}
