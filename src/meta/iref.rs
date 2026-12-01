use crate::*;

// ItemReferenceBox. ISO/IEC 14496-12:2022 Section 8.11.12
// This is used to work out how the items related to each other

ext! {
    name: Iref,
    versions: [0, 1],
    flags: {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Reference {
    pub reference_type: FourCC,
    pub from_item_id: u32,
    pub to_item_ids: Vec<u32>,
}

impl Reference {
    /// A reference box's `body`, all of it: `from_item_ID`, `reference_count`
    /// and that many `to_item_ID`s, 32 bits wide when `large`, else 16.
    fn decode_box(reference_type: FourCC, mut body: &[u8], large: bool) -> Result<Self> {
        let id_len = if large { 4 } else { 2 };
        if body.len() < id_len + 2 {
            return Err(Error::OverDecode(reference_type));
        }
        let from_item_id = Self::decode_id(&mut body, large)?;
        let reference_count = usize::from(u16::decode(&mut body)?);
        // The box holds exactly the IDs its count states: checked before they
        // are allocated.
        match (reference_count * id_len).cmp(&body.len()) {
            std::cmp::Ordering::Greater => return Err(Error::OverDecode(reference_type)),
            std::cmp::Ordering::Less => return Err(Error::UnderDecode(reference_type)),
            std::cmp::Ordering::Equal => {}
        }
        let mut to_item_ids = Vec::with_capacity(reference_count);
        for _ in 0..reference_count {
            to_item_ids.push(Self::decode_id(&mut body, large)?);
        }
        Ok(Reference {
            reference_type,
            from_item_id,
            to_item_ids,
        })
    }

    fn decode_id(body: &mut &[u8], large: bool) -> Result<u32> {
        if large {
            u32::decode(body)
        } else {
            u16::decode(body).map(u32::from)
        }
    }

    /// `id`, 32 bits wide when `large`, else 16: the encoder picks version 1,
    /// so `large`, whenever an ID needs more than 16 bits.
    fn encode_id<B: BufMut>(id: u32, buf: &mut B, large: bool) -> Result<()> {
        if large {
            id.encode(buf)
        } else {
            (id as u16).encode(buf)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Iref {
    pub references: Vec<Reference>,
}

impl AtomExt for Iref {
    type Ext = IrefExt;

    const KIND_EXT: FourCC = FourCC::new(b"iref");

    fn decode_body_ext<B: Buf>(buf: &mut B, ext: IrefExt) -> Result<Self> {
        // Item IDs are 16 bits wide in version 0 and 32 in version 1.
        let large = ext.version == IrefVersion::V1;
        let mut references = vec![];
        while buf.has_remaining() {
            // Each reference is a box (`SingleItemTypeReferenceBox`, or its
            // `Large` form in version 1) named by its reference type, decoded
            // within the size its header states. One stating more bytes than
            // the `iref` has left overruns it, as a child past its parent does
            // in `Any::decode_atom`: `OverDecode(iref)`.
            let header = Header::decode(buf)?;
            let size = header
                .size_within(buf.remaining())
                .ok_or(Error::OutOfBounds)?;
            let reference = Reference::decode_box(header.kind, buf.slice(size), large)?;
            buf.advance(size);
            references.push(reference);
        }
        Ok(Iref { references })
    }

    fn encode_body_ext<B: BufMut>(&self, buf: &mut B) -> Result<IrefExt> {
        let mut version = IrefVersion::V0;
        'reference: for reference in &self.references {
            if reference.from_item_id > (u16::MAX as u32) {
                version = IrefVersion::V1;
                break 'reference;
            }
            for id in &reference.to_item_ids {
                if *id > (u16::MAX as u32) {
                    version = IrefVersion::V1;
                    break 'reference;
                }
            }
        }
        let large = version == IrefVersion::V1;
        for reference in &self.references {
            // `reference_count` is 16 bits wide in both versions: a reference
            // of more IDs is refused before it is written, and its box's size
            // is the bytes written.
            let count = u16::try_from(reference.to_item_ids.len())
                .map_err(|_| Error::TooLarge(Self::KIND))?;
            buf.encode_atom(reference.reference_type, |buf| {
                Reference::encode_id(reference.from_item_id, buf, large)?;
                count.encode(buf)?;
                for &id in &reference.to_item_ids {
                    Reference::encode_id(id, buf, large)?;
                }
                Ok(())
            })?;
        }
        Ok(IrefExt { version })
    }
}
