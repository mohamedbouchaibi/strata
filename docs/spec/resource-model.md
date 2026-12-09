# Resource model, fragment M0

Status: draft 0, 2026-12-09. Nothing in this document is implemented yet
(see ROADMAP.md, Phase 8). Proofs are pen-and-paper and have not been
machine-checked.

Each claim is labelled:

| label            | meaning                                                         |
| ---------------- | --------------------------------------------------------------- |
| **Proposition**  | proved below by hand; not mechanised                            |
| **Model-checked**| verified by bounded exhaustive testing (none yet)               |
| **Invariant**    | a property the kernel implementation must maintain              |
| **Empirical**    | observed in execution, with the test that observed it (none yet)|
| **Conjecture**   | believed, not established                                       |
| **Open**         | unresolved; no current belief                                   |

## 1. Scope of M0

M0 is deliberately small: deterministic, terminating computations over a fixed,
finite set of explicitly named resources, with explicit failure. It omits
time, devices, concurrency inside a computation, non-termination and resource
creation with fresh names. Each omission is listed as an obstruction in §6.

## 2. States and transformations

Let $\mathrm{Id}$ be a finite set of resource identifiers, $V$ a set of values,
and $\bot \notin V$ a marker for "absent". A **state** is a total function
$\sigma : \mathrm{Id} \to V_\bot$. Write $\Sigma = V_\bot^{\mathrm{Id}}$. Note that
$\Sigma$ is a full product; §5.2 depends on this.

Let $E$ be a set of error values disjoint from $\Sigma$.

A **transformation** is a triple $f = (\llbracket f \rrbracket, R_f, W_f)$ where
$\llbracket f \rrbracket : \Sigma \to \Sigma + E$ is a total function and
$R_f, W_f \subseteq \mathrm{Id}$ are its declared read and write sets.

For $X \subseteq \mathrm{Id}$, $\sigma|_X$ is the restriction of $\sigma$ to $X$.

**Definition (well-formed).** $f$ is well-formed if

- **(W1) frame:** if $\llbracket f \rrbracket \sigma = \sigma' \in \Sigma$ then
  $\sigma'|_{\mathrm{Id} \setminus W_f} = \sigma|_{\mathrm{Id} \setminus W_f}$;
- **(W2) read dependence:** if $\sigma_1|_{R_f} = \sigma_2|_{R_f}$ then either
  $\llbracket f \rrbracket \sigma_1 = \llbracket f \rrbracket \sigma_2 \in E$, or
  both succeed with results $\sigma_1', \sigma_2'$ and
  $\sigma_1'|_{W_f} = \sigma_2'|_{W_f}$.

W2 makes success, the error value and the written values functions of
$\sigma|_{R_f}$ alone. A write to $x \in W_f \setminus R_f$ is blind. An
operation that checks whether $x$ is absent before writing it reads $x$, so
$x \in R_f \cap W_f$. $W_f$ is a may-write set: $f$ need not write every
element of it on every input.

Footprints are declarations. Two transformations with the same function but
different footprints are different triples.

## 3. Sequential composition

$$
\llbracket f ; g \rrbracket \sigma =
\begin{cases}
\llbracket g \rrbracket (\llbracket f \rrbracket \sigma) & \text{if } \llbracket f \rrbracket \sigma \in \Sigma \\
\llbracket f \rrbracket \sigma & \text{if } \llbracket f \rrbracket \sigma \in E
\end{cases}
\qquad R_{f;g} = R_f \cup R_g,\quad W_{f;g} = W_f \cup W_g.
$$

Failure is first-error, short-circuiting. The read set $R_f \cup R_g$ is
conservative: $R_f \cup (R_g \setminus W_f)$ would be unsound because $W_f$ is
only a may-write set.

$\mathrm{id} = (\mathrm{inl}, \varnothing, \varnothing)$.

**Proposition 1 (closure).** If $f$ and $g$ are well-formed, so is $f;g$.

*Proof.* W1: on success, both steps preserve values outside $W_f$ and $W_g$
respectively, so the result agrees with $\sigma$ outside $W_f \cup W_g$.

W2: let $\sigma_1|_R = \sigma_2|_R$ with $R = R_f \cup R_g$. By W2 for $f$, the
two runs of $f$ either fail with the same error (done) or succeed with
$\tau_1|_{W_f} = \tau_2|_{W_f}$. For $x \in R_g$: if $x \in W_f$ then
$\tau_1(x) = \tau_2(x)$ directly; otherwise $\tau_i(x) = \sigma_i(x)$ by W1 and
$\sigma_1(x) = \sigma_2(x)$ since $x \in R$. So $\tau_1|_{R_g} = \tau_2|_{R_g}$
and by W2 for $g$ the second step either fails identically or succeeds with
results $\rho_i$ agreeing on $W_g$. For $x \in W_f \setminus W_g$,
$\rho_i(x) = \tau_i(x)$ by W1 for $g$, and these agree. ∎

**Proposition 2 (monoid laws).** For all transformations,
$(f;g);h = f;(g;h)$ and $\mathrm{id};f = f = f;\mathrm{id}$, as triples.

*Proof.* The function component is Kleisli composition for the exception monad
$- + E$, which is associative with unit $\mathrm{inl}$. The footprint
components compose by union, which is associative with unit $\varnothing$. ∎

M0 therefore gives a **monoid** of well-formed transformations on the single
object $\Sigma$, not a category with many objects. The informal picture of
morphisms $A \to B$ between resource configurations requires typing states by
which resources are present and owned; that refinement (M1) is not yet defined.

## 4. Independence and partial parallel composition

**Definition.** $f \mathbin{\#} g$ iff
$W_f \cap (R_g \cup W_g) = \varnothing$ and $W_g \cap R_f = \varnothing$.

These are Bernstein's conditions (1966) applied to declared footprints.

**Proposition 3 (commutation up to error identity).** Let $f, g$ be well-formed
with $f \mathbin{\#} g$. For every $\sigma$:

1. $f;g$ succeeds on $\sigma$ iff $g;f$ succeeds on $\sigma$ iff both $f$ and
   $g$ succeed on $\sigma$;
2. if they succeed, $\llbracket f;g \rrbracket \sigma = \llbracket g;f \rrbracket \sigma$;
3. if they fail, the error values may differ.

*Proof.* (1) If $f$ succeeds on $\sigma$ with result $\tau$, then
$\tau|_{R_g} = \sigma|_{R_g}$ by W1, since $W_f \cap R_g = \varnothing$. By W2,
$g$ succeeds on $\tau$ iff it succeeds on $\sigma$. Symmetrically for $g;f$.

(2) Let $\rho = \llbracket f;g \rrbracket \sigma$ and
$\rho' = \llbracket g;f \rrbracket \sigma$. On $W_g$: $\rho|_{W_g}$ is what $g$
writes from $\tau$, and $\rho'|_{W_g}$ is what $g$ writes from $\sigma$
(preserved by the later $f$ by W1, as $W_f \cap W_g = \varnothing$). These
agree by W2 because $\tau|_{R_g} = \sigma|_{R_g}$. $W_f$ is symmetric. Outside
$W_f \cup W_g$ both equal $\sigma$ by W1.

(3) Counterexample: $R = W = \varnothing$ for both, $\llbracket f \rrbracket$
constantly $e_1$, $\llbracket g \rrbracket$ constantly $e_2 \ne e_1$. Then
$f \mathbin{\#} g$, $f;g$ yields $e_1$ and $g;f$ yields $e_2$. ∎

So the equivalence under which independent transformations commute must
identify error values, or report errors as a set rather than a sequence. Write
$\approx$ for equality on $\Sigma$ with all of $E$ identified.

**Definition (partial tensor).** $f \otimes g$ is defined iff
$f \mathbin{\#} g$, and then $f \otimes g = f;g$.

**Proposition 4 (partial associativity).** $(f \otimes g) \otimes h$ is defined
iff $f \otimes (g \otimes h)$ is defined iff $f, g, h$ are pairwise independent,
and then the two are equal.

*Proof.* Footprints of $f;g$ are unions, and each clause of $\#$ is an
emptiness of intersection, so $(f;g) \mathbin{\#} h$ iff $f \mathbin{\#} h$ and
$g \mathbin{\#} h$; similarly on the other side. Equality is Proposition 2. ∎

$\otimes$ is commutative up to $\approx$ by Proposition 3, and strictly on
successful runs.

**Open problem 1 (interchange).** In a monoidal category one expects
$(f \otimes g);(f' \otimes g') = (f;f') \otimes (g;g')$. Here the left side
needs $f \# g$ and $f' \# g'$, the right side needs $(f;f') \# (g;g')$, which
also requires $f \# g'$ and $g \# f'$. The two sides have different domains of
definition. Determine the exact domain on which both are defined and agree,
and whether a weaker law holds outside it. (Compare the interchange law of
concurrent Kleene algebra, which holds as an inequality.)

## 5. States, observations and the machine

### 5.1 Three levels

- **Mathematical state**: $\sigma \in \Sigma$ as above.
- **Observable state**: for a set $O \subseteq \mathrm{Id}$ of observable
  resources, $\mathrm{obs}_O(\sigma) = \sigma|_O$ and
  $\mathrm{obs}_O(e) = \mathsf{fail}$. Claims about reordering are made modulo
  $\approx_O$, equality of $\mathrm{obs}_O$.
- **Machine state**: registers, memory, page tables, TLB, caches, device
  registers, time. Related to $\Sigma$ by an abstraction function $\alpha$
  defined only on machine states satisfying the kernel invariants.

The intended correctness statement for a kernel executing $f$ is a simulation:
if machine state $m$ steps to $m'$ by running $f$, then
$\alpha(m') = \llbracket f \rrbracket(\alpha(m))$, with errors mapped
accordingly. This is **not established**. Phase 8 will compare the two
empirically, which can refute it but not prove it.

### 5.2 Minimal footprints

**Proposition 5.** For fixed $W$, if $f$ satisfies W2 with read sets $R_1$ and
$R_2$, it satisfies W2 with $R_1 \cap R_2$. Hence a least read set exists.

*Proof.* Let $\sigma_1, \sigma_2$ agree on $R_1 \cap R_2$. Define $\tau$ as
$\sigma_1$ on $R_1$ and $\sigma_2$ elsewhere. This is a state because $\Sigma$
is a full product. $\tau$ agrees with $\sigma_1$ on $R_1$ and with $\sigma_2$
on $R_2$, so by W2 the outcome on $\tau$ is equivalent to both. The
equivalence "same error, or both succeed and agree on $W$" is transitive. ∎

The least footprint is not computable for arbitrary programs, so the kernel
must work with declared over-approximations. When $\Sigma$ is restricted by an
invariant and is no longer a product, the construction of $\tau$ can fail.
Whether least footprints still exist in that case is **Open problem 2**.

## 6. Known obstructions

Each item is a reason the propositions above do not transfer directly to the
kernel. Phase 8 turns each one into a test or a counterexample.

- **O1 Hidden shared state.** Allocation reads and writes allocator state. If
  the allocator is a resource, two allocations are never independent, and the
  identifiers they return depend on order. Commutation would need equivalence
  up to renaming of fresh identifiers, which M0 cannot express.
- **O2 Aliasing.** M0 assumes distinct identifiers denote disjoint storage.
  **Invariant (planned):** the kernel's map from writable resource identifiers
  to physical frames is injective, and no frame is writable through two
  identifiers.
- **O3 Time.** A clock changes without any transformation writing it. Reading
  it breaks W2 unless time is modelled as an input. Excluded from M0.
- **O4 External output.** UART output appends to an external trace. Modelled as
  a resource every output writes, no two outputs are independent, and a
  committed output cannot be rolled back.
- **O5 Error identity.** Proposition 3(3).
- **O6 Non-termination.** M0 functions are total. Real computations need a
  budget, and a budget-exceeded failure depends on time (O3).
- **O7 Untrusted footprints.** Footprints declared by userspace mean nothing
  unless enforced. The planned enforcement is that a computation can touch
  only memory reachable through its capabilities, read-only for $R$ and
  writable for $W$. Then the effective footprint is contained in the declared
  one, which is the direction the propositions need.
- **O8 Residual machine state.** Registers, uninitialised memory and
  microarchitectural state are channels outside $\mathrm{Id}$. They can break W2
  even when memory access is confined.

## 7. Hypotheses

- **H1 (Conjecture).** If the kernel confines a computation's memory accesses
  to frames named by its capabilities, clears registers and fresh memory on
  entry, and excludes time and device access, then the computation is
  well-formed with respect to its capability sets, relative to $\alpha$.
- **H2 (Conjecture).** Given H1, a scheduler that reorders only computations
  satisfying $\#$ preserves $\approx_O$. This follows from Proposition 3 if H1
  holds; it will also be tested directly.
- **H3 (Conjecture).** For transactions of staged writes to in-memory objects,
  abort restores the pre-transaction state on the write set, and the
  sequential composition of independent transactions preserves this.
- **H4 (Conjecture).** The interchange law of Open problem 1 holds exactly
  when $f, g, f', g'$ are pairwise independent across the two sides, and a
  bounded search finds a counterexample whenever one cross pair conflicts.

## 8. Related work (to be reviewed; not yet read in depth)

No novelty is claimed. Propositions 1–5 are elementary and very likely known in
some form.

- Bernstein, "Analysis of programs for parallel processing" (1966): read/write
  independence conditions.
- Lucassen and Gifford, "Polymorphic effect systems" (1988).
- Bocchino et al., Deterministic Parallel Java (2009): region-based effect
  non-interference.
- Reynolds (2002), O'Hearn: separation logic and the frame rule. Calcagno,
  O'Hearn and Yang, "Local action and abstract separation logic" (2007). W1/W2
  resemble locality conditions there and should be compared precisely.
- Hoare, Möller, Struth, Wehrman, concurrent Kleene algebra (2009): the
  interchange law.
- Klein et al., seL4 (2009); KeyKOS and EROS: capability-based authority.
- Porter et al., TxOS, "Operating systems should provide transactions" (2009).
- Aviram et al., Determinator (2010): deterministic OS with explicit
  workspace merges.
- Girard, linear logic; Rust ownership and borrowing.
