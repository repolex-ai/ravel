//! What a "soul" means to ravel, in one place.
//!
//! One soul repo owns one ravel store. Whose store you ask is the soul
//! scope, and a federating reader (Syrinx) asks stores in place; two souls'
//! graphs are never mixed in one store.
//!
//! Every address in a store starts with that soul's root,
//! `https://subtexture.org/{squad}/{user}/`, the same root git-lex gives it
//! (per goodlux). [`crate::names::Names`] builds every one of them. Older
//! stores use the root all souls shared, `https://subtexture.org/ravel/…`, or an
//! opaque `urn:soul:<genesis>:…`; [`crate::readdress`] moves a store off the
//! former.
//!
//! The join with another engine's store rides the shared root, the time
//! anchor (`xsd:dateTime`, RFC 3339, identical on both sides), and explicit
//! edges that name Turn addresses.
